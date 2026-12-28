use crate::ast::*;
use crate::lexer::{Token, TokenKind};
use crate::span::{Applicability, Diagnostic, Span};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    pub diags: Vec<Diagnostic>,
    /// The item being read has a syntax error. Until it is given up, every token reads as the end of the file:
    /// what follows the first error is a guess, and errors about guesses help nobody.
    failed: bool,
}

/// `for x in xs { .. }` is read as `for __at_x in 0..xs.len { let x = xs[__at_x]; .. }`, and a list that is more than a
/// name gets one first: `{ let __in_x = xs[2..]; for .. }`. `for i, x in xs` has `i` in the place of `__at_x`.
///
/// `for x in move xs` takes the elements from the end of the list, so it turns the list around first:
/// `{ let mut __of_x = xs; __of_x.reverse(); for __at_x in 0..__of_x.len { let x = __of_x.pop().unwrap(); .. } }`.
pub const EACH_AT: &str = "__at_";
pub const EACH_IN: &str = "__in_";
pub const EACH_OF: &str = "__of_";

const RANGE_ENDS: &str = "a range in a pattern has written numbers at its ends: `n if n < N => ..`";
const NO_TUPLES: &str = "there are no tuples: give each value a name of its own, or make a struct for them";

/// The parts of a loop that was written as `for x in xs`.
pub struct ForEach<'a> {
    pub lanes: Option<Span>,
    pub index: Option<&'a str>,
    pub is_mut: bool,
    pub var: &'a str,
    pub takes: bool,
    pub list: &'a Expr,
    pub invariants: &'a [Contract],
    /// Its first statement is the `let` of `var`.
    pub body: &'a Block,
}

/// `xs[__at_x]`, or the `xs[i]` of `for i, x in xs`: nowhere else does an index stand before its list.
pub fn is_loop_item(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Index(list, at) => matches!(&at.kind, ExprKind::Ident(n) if n.starts_with(EACH_AT) || at.span.start < list.span.start),
        _ => false,
    }
}

/// The list in `__of_x.pop().unwrap()`.
pub fn taken_from(e: &Expr) -> Option<&Expr> {
    fn of<'a>(e: &'a Expr, name: &str) -> Option<&'a Expr> {
        match &e.kind {
            ExprKind::MethodCall { receiver, method, .. } if method == name => Some(receiver),
            _ => None,
        }
    }
    let list = of(of(e, "unwrap")?, "pop")?;
    matches!(&list.kind, ExprKind::Ident(n) if n.starts_with(EACH_OF)).then_some(list)
}

pub fn for_each(st: &Stmt) -> Option<ForEach<'_>> {
    fn parts(st: &Stmt, is_item: fn(&Expr) -> bool) -> Option<ForEach<'_>> {
        let Stmt::ForRange { lanes, var: at, end: Expr { kind: ExprKind::Field(list, _), .. }, invariants, body, .. } = st else { return None };
        match body.stmts.first()? {
            Stmt::Let { is_mut, name, value, .. } if is_item(value) => {
                let index = Some(at.as_str()).filter(|n| !n.starts_with(EACH_AT));
                Some(ForEach { lanes: *lanes, index, is_mut: *is_mut, var: name, takes: false, list, invariants, body })
            }
            _ => None,
        }
    }
    let Stmt::Expr(Expr { kind: ExprKind::Block(b), .. }) = st else { return parts(st, is_loop_item) };
    match &b.stmts[..] {
        [Stmt::Let { name, value, .. }, each] if name.starts_with(EACH_IN) => parts(each, is_loop_item).map(|e| ForEach { list: value, ..e }),
        [Stmt::Let { name, value, .. }, _, each] if name.starts_with(EACH_OF) => parts(each, |e| taken_from(e).is_some()).map(|e| ForEach { list: value, takes: true, ..e }),
        _ => None,
    }
}

/// The name in front of `xs` or `mesh.points`. Any other list has none.
fn place_name(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field(of, _) => place_name(of),
        _ => None,
    }
}

/// Only an item can begin with one of these.
fn begins_item(kind: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, Pub | Fn | Gpu | Struct | Enum | Const | Test | At | Declare | Comptime | Spec | Sealed | Plugin | Extern)
}

/// A block, or a `match` with only blocks, that does not end in a value.
fn has_no_value(e: &Expr) -> bool {
    fn block(b: &Block) -> bool {
        match (&b.tail, b.stmts.last()) {
            (Some(t), _) => has_no_value(t),
            (None, Some(Stmt::If { then_blk, else_blk: Some(e), .. })) => block(then_blk) && block(e),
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
            failed: false,
        }
    }

    fn peek(&self) -> &Token {
        self.peek_at(0)
    }

    fn peek_at(&self, offset: usize) -> &Token {
        let end = self.tokens.last().unwrap();
        if self.failed { end } else { self.tokens.get(self.pos + offset).unwrap_or(end) }
    }

    /// Reports the first error of an item and gives the item up.
    fn fail(&mut self, d: Diagnostic) {
        if !self.failed {
            self.diags.push(d);
            self.failed = true;
        }
    }

    /// The next item after a broken one that began at token `from`: outside all braces and after a `}` or a `;`.
    fn next_item(&mut self, from: usize) {
        self.failed = false;
        let mut depth = 0;
        for i in from..self.tokens.len() {
            let after_end = i > from && matches!(self.tokens[i - 1].kind, TokenKind::RBrace | TokenKind::Semi);
            let kind = &self.tokens[i].kind;
            // `self.pos` is where reading stopped. An item inside a block means that the `}` before it is missing.
            if i > from && i >= self.pos && after_end && begins_item(kind) && (depth <= 0 || i == self.pos) {
                self.pos = i;
                return;
            }
            match kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth -= 1,
                _ => {}
            }
        }
        self.pos = self.tokens.len() - 1;
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if !self.failed && self.pos + 1 < self.tokens.len() {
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
        self.expect_unless(kind, expected_msg, &[])
    }

    /// With what to write instead of something that other languages have in this place.
    fn expect_unless(&mut self, kind: &TokenKind, expected_msg: &str, habits: &[(TokenKind, &str)]) -> Span {
        if self.at(kind) {
            self.advance().span
        } else {
            let sp = self.peek().span;
            let msg = format!("expected {}, found {}", expected_msg, self.peek().kind.shown());
            let label = self.habit(habits).unwrap_or_else(|| format!("expected {}", expected_msg));
            self.fail(Diagnostic::error("SYN001", msg, sp, label));
            sp
        }
    }

    fn habit(&self, habits: &[(TokenKind, &str)]) -> Option<String> {
        habits.iter().find(|(k, _)| self.at(k)).map(|(_, label)| label.to_string())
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
        self.expect_ident_unless(&[])
    }

    fn expect_ident_unless(&mut self, habits: &[(TokenKind, &str)]) -> (String, Span) {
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
                let msg = format!("expected a name, found {}", self.peek().kind.shown());
                let label = self.habit(habits).unwrap_or_else(|| "expected a name".to_string());
                self.fail(Diagnostic::error("SYN002", msg, sp, label));
                ("<err>".to_string(), sp)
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
        if self.failed {
            self.next_item(0);
        }

        while !self.at(&TokenKind::Eof) {
            let from = self.pos;
            items.extend(self.parse_item());
            if self.failed {
                self.next_item(from);
            } else if self.pos == from {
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
                    let (key_or_val, is_str) = self.parse_attr_atom();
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
                        let (val, val_is_str) = self.parse_attr_atom();
                        args.push(AttrArg {
                            key: Some(key_or_val),
                            value: format!("{}{}", op_prefix, val),
                            is_str: val_is_str && op_prefix.is_empty(),
                        });
                    } else {
                        args.push(AttrArg {
                            key: None,
                            value: key_or_val,
                            is_str,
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

    fn parse_attr_atom(&mut self) -> (String, bool) {
        let tok = self.advance();
        match tok.kind {
            TokenKind::Ident(s) => (s, false),
            TokenKind::Str(s) => (s, true),
            TokenKind::Int(n) => (n.to_string(), false),
            TokenKind::Float(f) => (f.to_string(), false),
            TokenKind::True => ("true".to_string(), false),
            TokenKind::False => ("false".to_string(), false),
            other => (other.shown().trim_matches('`').to_string(), false),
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
                Some(Item::ExternC { header, others: vec![], span: start.merge(end) })
            }
            _ => {
                let tok = self.peek().clone();
                let label = match &tok.kind {
                    TokenKind::Ident(w) if matches!(w.as_str(), "module" | "package") => "the first line of a file is `mod name;`",
                    TokenKind::Ident(w) if matches!(w.as_str(), "func" | "function" | "def") => "a function is `fn name(x: f32) f32 { .. }`",
                    TokenKind::Ident(w) if matches!(w.as_str(), "import" | "include") => "write `use name.{ a, b };`, after `mod`",
                    TokenKind::Ident(w) if w == "static" => "write `const NAME: f32 = 1.0;`",
                    TokenKind::Use => "`use` stands above all functions, right after `mod`",
                    TokenKind::Let => "write `const NAME: f32 = 1.0;`: there are no variables outside functions",
                    TokenKind::Impl | TokenKind::Trait => "there are no methods to define: write a `fn` that takes the value",
                    TokenKind::RBrace => "this `}` closes nothing",
                    _ => "expected `fn`, `gpu fn`, `comptime fn`, `declare`, `struct`, `enum`, `const`, `spec`, or `test`",
                };
                let msg = format!("expected a function or another item, found {}", tok.kind.shown());
                self.fail(Diagnostic::error("SYN003", msg, tok.span, label));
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
                        let fattrs = self.parse_attrs();
                        let (fname, name_span) = self.expect_ident();
                        let fstart = fattrs.first().map_or(name_span, |a| a.span);
                        self.expect(&TokenKind::Colon, "`:`");
                        let ty = self.parse_type();
                        let fend = self.tokens[self.pos.saturating_sub(1)].span;
                        fs.push(FieldDecl { attrs: fattrs, name: fname, ty, span: fstart.merge(fend) });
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
                        let vattrs = self.parse_attrs();
                        let (vname, name_span) = self.expect_ident();
                        let vstart = vattrs.first().map_or(name_span, |a| a.span);
                        let mut vend = name_span;
                        let payload = if self.eat(&TokenKind::LParen) {
                            let t = self.parse_type();
                            vend = self.expect(&TokenKind::RParen, "`)`");
                            Some(t)
                        } else {
                            None
                        };
                        vs.push(VariantDecl { attrs: vattrs, name: vname, payload, span: vstart.merge(vend) });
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
            let field_attrs = self.parse_attrs();
            if self.at(&TokenKind::DotDot) {
                for a in &field_attrs {
                    self.diags.push(Diagnostic::error(
                        "JSN001",
                        format!("cannot put `@{}` on a `..rest` open-record tail", a.name),
                        a.span,
                        "write `@json(\"name\")` on a named field",
                    ));
                }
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
            if self.at(&TokenKind::Pub) {
                self.needless_word("a field has no `pub`: who sees the struct sees its fields");
            }
            let (fname, name_span) = self.expect_ident();
            let fstart = field_attrs.first().map_or(name_span, |a| a.span);
            self.expect(&TokenKind::Colon, "`:`");
            let ty = self.parse_type();
            let fend = self.tokens[self.pos.saturating_sub(1)].span;
            fields.push(FieldDecl {
                attrs: field_attrs,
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
            let variant_attrs = self.parse_attrs();
            let (vname, name_span) = self.expect_ident();
            let vstart = variant_attrs.first().map_or(name_span, |a| a.span);
            let mut vend = name_span;
            let payload = if self.eat(&TokenKind::LParen) {
                let t = self.parse_type();
                vend = self.expect(&TokenKind::RParen, "`)`");
                Some(t)
            } else {
                None
            };
            variants.push(VariantDecl {
                attrs: variant_attrs,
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
        if let TokenKind::Str(text) = &self.peek().kind {
            let words: Vec<_> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
            let (name, sp) = (format!("t_{}", words.join("_")), self.peek().span);
            self.diags.push(
                Diagnostic::error("SYN004", "the name of a test is a name, not a text", sp, format!("write `{}`", name))
                    .with_suggestion(format!("write `{}`", name), Applicability::MachineApplicable, sp, name),
            );
            self.advance();
            let body = self.parse_block();
            return TestDecl { attrs, name: "<err>".to_string(), span: start.merge(body.span), body };
        }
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
                self.expect(&TokenKind::Semi, "`;` and the length, as in `[f32; 3]` (a slice is `[]f32`)");
                TypeExpr::Array(Box::new(of), self.parse_array_len().0)
            }
        } else {
            if matches!(self.peek().kind, TokenKind::Amp | TokenKind::Star) {
                let tok = self.peek().clone();
                let label = "a parameter `xs: []f32` borrows as it is, and `mut xs: []f32` may be changed";
                self.fail(Diagnostic::error("SYN002", format!("expected a type, found {}", tok.kind.shown()), tok.span, label));
            }
            let (name, _) = self.expect_ident_unless(&[
                (TokenKind::LParen, NO_TUPLES),
                (TokenKind::Eq, "`let x = 3;` finds the type itself"),
            ]);
            if self.at(&TokenKind::Lt) && name.starts_with(|c: char| c.is_ascii_uppercase()) {
                let sp = self.peek().span;
                self.fail(Diagnostic::error("SYN001", format!("the types of `{}` stand in square brackets", name), sp, format!("write `{}[T]`", name)));
            }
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
        }
        // Also behind the `?`: `str?!str` may fail, and may have nothing to give.
        if self.eat(&TokenKind::Bang) {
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
            if self.at(&TokenKind::At) && self.is_loop_attr() {
                stmts.push(self.parse_loop_attr());
                continue;
            }
            let is_local_const = matches!(self.peek().kind, TokenKind::Const)
                || (matches!(self.peek().kind, TokenKind::Pub) && self.peek_at(1).kind == TokenKind::Const);
            if !is_local_const && begins_item(&self.peek().kind) && Self::contextual_ident_name(&self.peek().kind).is_none() {
                let tok = self.peek().clone();
                let msg = format!("expected `}}` before {}", tok.kind.shown());
                let label = match tok.kind {
                    TokenKind::Fn => "a function stands outside of other functions; a small one can be a closure, `let f = |x| x + 1;`",
                    _ => "this cannot stand in a block",
                };
                self.fail(Diagnostic::error("SYN001", msg, tok.span, label).with_secondary(start, "the block begins here"));
                break;
            }
            self.other_statement();
            match &self.peek().kind {
                TokenKind::Let => stmts.push(self.parse_let(false)),
                TokenKind::Const => stmts.push(Stmt::Const(self.parse_const(false))),
                TokenKind::Pub if self.peek_at(1).kind == TokenKind::Const => {
                    self.needless_word("a `const` inside a function has no `pub`");
                    stmts.push(Stmt::Const(self.parse_const(false)));
                }
                TokenKind::Loop if self.peek_at(1).kind == TokenKind::LBrace => {
                    self.wrong_word("loop", "while true");
                    let at = self.advance().span;
                    let body = self.parse_block();
                    let span = at.merge(body.span);
                    stmts.push(Stmt::While { cond: Expr { kind: ExprKind::Bool(true), span: at }, invariants: Vec::new(), decreases: Vec::new(), body, span });
                }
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
                TokenKind::For => stmts.push(self.parse_for(None)),
                TokenKind::Ret => stmts.push(self.parse_ret()),
                TokenKind::Ident(w) if w == "return" => {
                    self.wrong_word("return", "ret");
                    stmts.push(self.parse_ret());
                }
                TokenKind::Ident(w) if w == "continue" => {
                    self.wrong_word("continue", "cont");
                    stmts.push(Stmt::Cont(self.advance().span));
                }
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
                TokenKind::If if self.peek_at(1).kind == TokenKind::Let => {
                    let expr = self.parse_if_let(false);
                    if self.at(&TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    }
                    stmts.push(Stmt::Expr(expr));
                }
                TokenKind::If => {
                    let stmt = self.parse_if_stmt();
                    stmts.push(stmt);
                }
                _ => {
                    let expr = self.parse_statement_expr();
                    let expr = match self.parse_assignment(expr) {
                        Ok(assignment) => {
                            self.eat(&TokenKind::Semi);
                            stmts.push(assignment);
                            continue;
                        }
                        Err(expr) => expr,
                    };
                    if self.eat(&TokenKind::Semi) {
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

    /// `= value`, `+= value` and so on behind `target`, or the target alone.
    fn parse_assignment(&mut self, target: Expr) -> Result<Stmt, Expr> {
        let op = match self.peek().kind {
            TokenKind::Eq => AssignOp::Set,
            TokenKind::PlusEq => AssignOp::Add,
            TokenKind::MinusEq => AssignOp::Sub,
            TokenKind::StarEq => AssignOp::Mul,
            TokenKind::SlashEq => AssignOp::Div,
            TokenKind::PercentEq => AssignOp::Mod,
            TokenKind::AmpEq => AssignOp::BitAnd,
            TokenKind::PipeEq => AssignOp::BitOr,
            TokenKind::CaretEq => AssignOp::BitXor,
            TokenKind::ShlEq => AssignOp::Shl,
            TokenKind::ShrEq => AssignOp::Shr,
            _ => return Err(target),
        };
        self.advance();
        let value = self.parse_expr(true);
        let span = target.span.merge(value.span);
        Ok(Stmt::Assign { target, op, value, span })
    }

    /// What an arm gives. One statement without a value needs no braces: `None => break,` and `Some(n) => sum += n,`
    /// are a block that ends where the statement does.
    fn parse_arm_body(&mut self) -> Expr {
        for (word, right) in [("return", "ret"), ("continue", "cont")] {
            if matches!(&self.peek().kind, TokenKind::Ident(w) if w == word) {
                self.wrong_word(word, right);
                self.tokens[self.pos].kind = if right == "ret" { TokenKind::Ret } else { TokenKind::Cont };
            }
        }
        let stmt = match self.peek().kind {
            TokenKind::Break => Stmt::Break(self.advance().span),
            TokenKind::Cont => Stmt::Cont(self.advance().span),
            TokenKind::Ret if self.peek_at(1).kind == TokenKind::Comma => Stmt::Ret { value: None, span: self.advance().span },
            TokenKind::Ret => self.parse_ret(),
            _ => {
                let value = self.parse_statement_expr();
                match self.parse_assignment(value) {
                    Ok(assignment) => assignment,
                    Err(value) => return value,
                }
            }
        };
        let span = crate::fmt::stmt_span(&stmt);
        Expr { kind: ExprKind::Block(Block { stmts: vec![stmt], tail: None, span }), span }
    }

    /// A statement of another language: a word that means nothing here, with something behind it that can only follow
    /// such a word.
    fn other_statement(&mut self) {
        let TokenKind::Ident(word) = &self.peek().kind else { return };
        let word = word.clone();
        let next = &self.peek_at(1).kind;
        if !matches!(next, TokenKind::Ident(_) | TokenKind::LBrace | TokenKind::Mut | TokenKind::Int(_) | TokenKind::Str(_)) {
            return;
        }
        let label = match word.as_str() {
            "var" => "write `let mut`, or `let` if it never changes",
            "elif" | "elsif" | "elseif" => "write `else if`",
            "switch" | "when" => "write `match n { 1 => a(), 2 => b(), _ => c() }`",
            "do" => "write `while true { .. if done { break; } }`",
            "foreach" => "write `for x in xs { .. }`",
            "try" if *next != TokenKind::LBrace => "a `?` behind the call hands an error on: `let x = f()?;`",
            "try" => "an error is a value: hand it on with `f()?`, or look at it with `match f() { Ok(x) => .., Err(e) => .. }`",
            "throw" | "raise" => "an error is a value: `ret err(\"why\");` in a function that gives a `T!str`",
            "async" | "await" => "nothing is `async`: `let job = io.spawn(|| f(x));` starts a call beside this one, and `io.join(job)` waits for its value",
            "static" => "use `const` for a fixed value; what changes is a variable or a parameter",
            "echo" | "print" => "write `io.println(text);` with the parameter `cap io: Io`",
            "import" => "`use name;` stands at the top of the file",
            _ => return,
        };
        let sp = self.peek().span;
        self.fail(Diagnostic::error("SYN004", format!("there is no `{}`", word), sp, label));
    }

    /// `P = x` of `if let P = x`, as the first arm of a `match` that still needs its body.
    fn parse_let_head(&mut self) -> (Pattern, Expr) {
        self.expect(&TokenKind::Let, "`let`");
        let pattern = self.parse_pattern();
        self.expect(&TokenKind::Eq, "`=`");
        let value = self.parse_expr(false);
        if let ExprKind::Binary(BinOp::And | BinOp::Or, ..) = &value.kind {
            let hint = "write the other condition as an `if` inside, or use `match`";
            self.fail(Diagnostic::error("SYN001", "`let` has no `&&` or `||` beside it", value.span, hint));
        }
        (pattern, value)
    }

    fn two_arms(value: Expr, pattern: Pattern, body: Block, other: Block, form: ArmForm, span: Span) -> Expr {
        let arm = |pattern, b: Block, form| MatchArm { pattern, cond: None, span: b.span, body: Expr { span: b.span, kind: ExprKind::Block(b) }, form };
        let all = Pattern { kind: PatternKind::Wildcard, span: pattern.span };
        let arms = vec![arm(pattern, body, ArmForm::Arm), arm(all, other, form)];
        Expr { kind: ExprKind::Match { scrutinee: Box::new(value), arms }, span }
    }

    /// `if let P = x { a } else { b }` is `match x { P => { a } _ => { b } }`. Without a value it needs no `else`.
    fn parse_if_let(&mut self, gives_value: bool) -> Expr {
        let start = self.expect(&TokenKind::If, "`if`");
        let (pattern, value) = self.parse_let_head();
        let body = self.parse_block();
        let other = if gives_value || self.at(&TokenKind::Else) {
            self.expect(&TokenKind::Else, "`else` in if-expression");
            match (&self.peek().kind, &self.peek_at(1).kind) {
                (TokenKind::If, TokenKind::Let) => Self::only(self.parse_if_let(gives_value)),
                (TokenKind::If, _) if gives_value => Self::only(self.parse_if_expr()),
                (TokenKind::If, _) => {
                    let nested = self.parse_if_stmt();
                    let span = if let Stmt::If { span, .. } = &nested { *span } else { body.span };
                    Block { stmts: vec![nested], tail: None, span }
                }
                _ => self.parse_block(),
            }
        } else {
            Block { stmts: Vec::new(), tail: None, span: Self::end_of(body.span) }
        };
        let span = start.merge(other.span);
        Self::two_arms(value, pattern, body, other, ArmForm::IfLet, span)
    }

    /// The place of something that is not in the text. No other expression has it.
    fn end_of(span: Span) -> Span {
        Span::new(span.end, span.end)
    }

    fn only(e: Expr) -> Block {
        Block { span: e.span, stmts: Vec::new(), tail: Some(Box::new(e)) }
    }

    /// `let Some(x) = o else { ret 0; };` is `let x = match o { Some(x) => x, _ => { ret 0; } };`.
    fn parse_let_else(&mut self, start: Span) -> Stmt {
        let name_span = self.peek().span;
        let pattern = self.parse_pattern();
        let name = pattern.names().first().map(|n| n.to_string()).unwrap_or_else(|| {
            let hint = "`if let`, or `match`";
            self.fail(Diagnostic::error("SYN001", "this pattern gives no name to a value", name_span, hint));
            "_".to_string()
        });
        self.expect(&TokenKind::Eq, "`=`");
        let value = self.parse_expr(true);
        self.expect(&TokenKind::Else, "`else { .. }`, because the pattern may not fit");
        let other = self.parse_block();
        let span = start.merge(other.span);
        self.eat(&TokenKind::Semi);
        let taken = Self::only(Expr { kind: ExprKind::Ident(name.clone()), span: name_span });
        let value = Self::two_arms(value, pattern, taken, other, ArmForm::LetElse, span);
        Stmt::Let { is_mut: false, is_ghost: false, name, name_span, ty: None, value, span }
    }

    fn parse_let(&mut self, is_ghost: bool) -> Stmt {
        let start = self.expect(&TokenKind::Let, "`let`");
        if !is_ghost && matches!((&self.peek().kind, &self.peek_at(1).kind), (TokenKind::Ident(_), TokenKind::LParen | TokenKind::ColonColon)) {
            return self.parse_let_else(start);
        }
        let is_mut = self.eat(&TokenKind::Mut);
        let (name, name_span) = self.expect_ident_unless(&[(TokenKind::LParen, NO_TUPLES)]);
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        self.expect_unless(&TokenKind::Eq, "`=`", &[
            (TokenKind::Semi, "a variable has a value from the start: `let mut x: u32 = 0;`"),
            (TokenKind::Comma, "one `let` for each name"),
            (TokenKind::LBrace, "take the fields one by one: `let x = p.x;`"),
        ]);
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
            if self.at(&TokenKind::If) && self.peek_at(1).kind == TokenKind::Let {
                let b = Self::only(self.parse_if_let(false));
                end = b.span;
                Some(b)
            } else if self.at(&TokenKind::If) {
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
        if self.peek_at(1).kind == TokenKind::Let {
            return self.parse_if_let(true);
        }
        let start = self.expect(&TokenKind::If, "`if`");
        let cond = self.parse_expr(false);
        let then_blk = self.parse_block();
        self.expect_unless(&TokenKind::Else, "`else` in if-expression", &[(TokenKind::Semi, "an `if` that gives a value needs one for the other case too")]);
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
        if self.at(&TokenKind::Let) {
            // `while let P = x { a }` is `while true { match x { P => { a } _ => { break; } } }`.
            let (pattern, value) = self.parse_let_head();
            let body = self.parse_block();
            let span = start.merge(body.span);
            let other = Block { stmts: vec![Stmt::Break(start)], tail: None, span: Self::end_of(body.span) };
            let cond = Expr { kind: ExprKind::Bool(true), span: start };
            let body = Self::only(Self::two_arms(value, pattern, body, other, ArmForm::WhileLet, span));
            return Stmt::While { cond, invariants: Vec::new(), decreases: Vec::new(), body, span };
        }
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

    /// `@lanes`, or something else with an `@` right before a loop.
    fn is_loop_attr(&self) -> bool {
        match &self.peek_at(1).kind {
            TokenKind::Ident(name) => name == "lanes" || matches!(self.peek_at(2).kind, TokenKind::For | TokenKind::While),
            _ => false,
        }
    }

    fn parse_loop_attr(&mut self) -> Stmt {
        let at = self.advance().span;
        let (name, name_span) = self.expect_ident();
        let at = at.merge(name_span);
        let hint = "write `@lanes for .. { s += x; }`: the float sums of the loop are added up in eight parts";
        if name != "lanes" {
            self.fail(Diagnostic::error("SYN001", format!("a loop has no attribute `@{}`", name), at, hint));
        } else if !self.at(&TokenKind::For) {
            self.fail(Diagnostic::error("SYN001", format!("expected a `for` loop after `@lanes`, found {}", self.peek().kind.shown()), at, hint));
        }
        self.parse_for(Some(at))
    }

    fn parse_for(&mut self, lanes: Option<Span>) -> Stmt {
        let start = self.expect(&TokenKind::For, "`for`");
        if self.at(&TokenKind::LParen) {
            let hint = "the index and the element stand without brackets: `for i, x in xs { .. }`";
            self.fail(Diagnostic::error("SYN001", "expected a name, found `(`", self.peek().span, hint));
        }
        let place_of = |p: &mut Self, word: TokenKind| p.at(&word).then(|| p.advance().span);
        let no_mut = |p: &mut Self, at: Span| {
            let hint = "leave `mut` out. To change the list, go over its indexes: `for i in 0..xs.len { xs[i] = .. }`";
            p.fail(Diagnostic::error("SYN001", "the variable of a `for` loop cannot be `mut`", at, hint));
        };
        let mut is_mut = place_of(self, TokenKind::Mut);
        let (mut var, mut var_span) = self.expect_ident();
        let mut index = None;
        if self.eat(&TokenKind::Comma) {
            if let Some(at) = is_mut {
                no_mut(self, at);
            }
            index = Some((var, var_span));
            is_mut = place_of(self, TokenKind::Mut);
            (var, var_span) = self.expect_ident();
        }
        let in_span = self.expect(&TokenKind::In, "`in`");
        let taken = place_of(self, TokenKind::Move);
        let first = self.parse_expr(false);
        let each = matches!(self.peek().kind, TokenKind::LBrace | TokenKind::Inv);
        let numbers = matches!(self.peek().kind, TokenKind::DotDot | TokenKind::DotDotEq);
        if let (Some(at), None) = (is_mut, taken) {
            no_mut(self, at);
        }
        if let Some((name, at)) = &index {
            let wrong = if numbers {
                Some(("numbers have no index", "`for i in 0..n { .. }`, or a list: `for i, x in xs { .. }`"))
            } else if name == "_" {
                Some(("an index without a name", "leave it out: `for x in xs { .. }`"))
            } else if *name == var || (taken.is_none() && place_name(&first) == Some(name.as_str())) {
                Some(("the index needs a name of its own", "`for i, x in xs { .. }`"))
            } else {
                None
            };
            if let Some((message, hint)) = wrong {
                self.fail(Diagnostic::error("SYN001", message, *at, hint));
            }
        }
        if let (Some(at), true) = (taken, numbers || lanes.is_some()) {
            let message = if numbers { "numbers are not in a list" } else { "a loop with `@lanes` only reads its list" };
            self.fail(Diagnostic::error("SYN001", message, at, "leave `move` out"));
        }
        let inclusive = self.eat(&TokenKind::DotDotEq);
        if !inclusive && !each {
            self.expect(&TokenKind::DotDot, "`..`, as in `for i in 0..n`, or `{`, as in `for x in xs {`");
        }
        let second = if each { None } else { Some(self.parse_expr(false)) };
        let mut invariants = Vec::new();
        while self.at(&TokenKind::Inv) {
            if let Some(c) = self.parse_contract_clause() {
                invariants.push(c);
            } else {
                break;
            }
        }
        let mut body = self.parse_block();
        let span = lanes.unwrap_or(start).merge(body.span);
        let Some(end) = second else {
            // Every part gets a place of its own in the text: later stages find the type of a value by it.
            let whole = first.span;
            let name = |n: String, span| Expr { kind: ExprKind::Ident(n), span };
            let bind = |is_mut, name: String, name_span, value: Expr, span| Stmt::Let { is_mut, is_ghost: false, name, name_span, ty: None, value, span };
            let mut before = Vec::new();
            let (at, at_span) = index.unwrap_or_else(|| (format!("{}{}", EACH_AT, var), in_span));
            let (list, item) = if let Some(by) = taken {
                let of = format!("{}{}", EACH_OF, var);
                let part = |from, to| Span::new(by.start + from, by.start + to);
                let list = |span| name(of.clone(), span);
                let call = |of: Expr, method: &str, span| Expr { kind: ExprKind::MethodCall { receiver: Box::new(of), method: method.into(), args: Vec::new() }, span };
                before.push(bind(true, of.clone(), by, first, by.merge(whole)));
                before.push(Stmt::Expr(call(list(part(0, 1)), "reverse", part(0, 2))));
                (list(part(0, 3)), call(call(list(part(1, 2)), "pop", part(1, 3)), "unwrap", part(1, 4)))
            } else {
                let list = if place_name(&first).is_some() {
                    first
                } else {
                    let of = format!("{}{}", EACH_IN, var);
                    before.push(bind(false, of.clone(), in_span, first, in_span.merge(whole)));
                    name(of, Span::new(in_span.start, in_span.start + 1))
                };
                let index = Box::new(name(at.clone(), at_span));
                (list.clone(), Expr { kind: ExprKind::Index(Box::new(list), index), span: in_span.merge(whole) })
            };
            body.stmts.insert(0, bind(is_mut.is_some(), var, var_span, item, var_span.merge(whole)));
            let each = Stmt::ForRange {
                lanes,
                var: at,
                start: Expr { kind: ExprKind::Int(0), span: start },
                end: Expr { kind: ExprKind::Field(Box::new(list), "len".into()), span: start.merge(whole) },
                inclusive: false,
                invariants,
                body,
                span,
            };
            if before.is_empty() {
                return each;
            }
            before.push(each);
            return Stmt::Expr(Expr { kind: ExprKind::Block(Block { stmts: before, tail: None, span }), span });
        };
        Stmt::ForRange { lanes, var, start: first, end, inclusive, invariants, body, span }
    }

    /// A word of other languages. What is meant is clear, so reading goes on.
    fn wrong_word(&mut self, word: &str, right: &str) {
        let sp = self.peek().span;
        self.diags.push(
            Diagnostic::error("SYN004", format!("`{}` is written `{}`", word, right), sp, format!("write `{}`", right))
                .with_suggestion(format!("write `{}`", right), Applicability::MachineApplicable, sp, right),
        );
    }

    /// A word that says nothing here. What is meant is clear without it.
    fn needless_word(&mut self, message: &str) {
        let word = self.advance().span;
        let sp = Span { end: self.peek().span.start, ..word };
        self.diags.push(
            Diagnostic::error("SYN004", message, word, "leave it out")
                .with_suggestion("leave it out", Applicability::MachineApplicable, sp, ""),
        );
    }

    /// At `ret`, or a word that means it.
    fn parse_ret(&mut self) -> Stmt {
        let start = self.advance().span;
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

    fn infix_op(kind: &TokenKind) -> Option<BinOp> {
        match kind {
            TokenKind::OrOr => Some(BinOp::Or),
            TokenKind::AndAnd => Some(BinOp::And),
            TokenKind::Pipe => Some(BinOp::BitOr),
            TokenKind::Caret => Some(BinOp::BitXor),
            TokenKind::Amp => Some(BinOp::BitAnd),
            TokenKind::EqEq => Some(BinOp::Eq),
            TokenKind::BangEq => Some(BinOp::Ne),
            TokenKind::Lt => Some(BinOp::Lt),
            TokenKind::LtEq => Some(BinOp::Le),
            TokenKind::Gt => Some(BinOp::Gt),
            TokenKind::GtEq => Some(BinOp::Ge),
            TokenKind::Shl => Some(BinOp::Shl),
            TokenKind::Shr => Some(BinOp::Shr),
            TokenKind::Plus => Some(BinOp::Add),
            TokenKind::Minus => Some(BinOp::Sub),
            TokenKind::Star => Some(BinOp::Mul),
            TokenKind::Slash => Some(BinOp::Div),
            TokenKind::Percent => Some(BinOp::Mod),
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
            if let TokenKind::Ident(w) = &self.peek().kind {
                let next = &self.peek_at(1).kind;
                let sign = match w.as_str() {
                    "and" => "&&",
                    "or" => "||",
                    _ => break,
                };
                if !matches!(next, TokenKind::Ident(_) | TokenKind::Int(_) | TokenKind::Str(_) | TokenKind::Bang | TokenKind::True | TokenKind::False) {
                    break;
                }
                let (word, sp) = (w.clone(), self.peek().span);
                self.fail(Diagnostic::error("SYN004", format!("`{}` is written `{}`", word, sign), sp, format!("write `{}`", sign))
                    .with_suggestion(format!("write `{}`", sign), Applicability::MachineApplicable, sp, sign));
            }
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
                if let TokenKind::Int(_) = self.peek().kind {
                    let sp = self.peek().span;
                    self.fail(Diagnostic::error("SYN002", format!("expected a name, found {}", self.peek().kind.shown()), sp, NO_TUPLES));
                }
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
                let mut map_default = None;
                while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
                    if slice_args.len() == 1
                        && matches!(slice_args[0], SliceArg::Index(_))
                        && matches!(&self.peek().kind, TokenKind::Ident(s) if s == "default")
                        && self.peek_at(1).kind == TokenKind::Colon
                    {
                        self.advance();
                        self.advance();
                        map_default = Some(self.parse_expr(true));
                        break;
                    }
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
                if let Some(default) = map_default {
                    if let SliceArg::Index(key) = slice_args.remove(0) {
                        lhs = Expr {
                            kind: ExprKind::IndexOr {
                                base: Box::new(lhs),
                                key: Box::new(key),
                                default: Box::new(default),
                            },
                            span,
                        };
                        continue;
                    }
                }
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

            if let Some(op) = Self::infix_op(&self.peek().kind) {
                if op.binds() < min_bp {
                    break;
                }
                self.advance();
                let rhs = self.parse_bp(op.binds() + 1, allow_struct);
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
                self.no_suffix(tok.span);
                Expr {
                    kind: ExprKind::Int(v),
                    span: tok.span,
                }
            }
            TokenKind::Float(v) => {
                self.advance();
                self.no_suffix(tok.span);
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
            // A number that says its type. Both parts have the same place, which no written `as` has.
            TokenKind::Byte(b) => {
                self.advance();
                let number = Expr { kind: ExprKind::Int(b.into()), span: tok.span };
                Expr { kind: ExprKind::Cast(Box::new(number), TypeExpr::Named("u8".to_string(), Vec::new())), span: tok.span }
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
                let range = "a range has no brackets and no methods. To count down: `for i in 0..n { let k = n - 1 - i; .. }`";
                let end = self.expect_unless(&TokenKind::RParen, "`)`", &[(TokenKind::Comma, NO_TUPLES), (TokenKind::DotDot, range), (TokenKind::DotDotEq, range)]);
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
                    let (pname, _) = self.expect_ident_unless(&[
                        (TokenKind::LParen, "two values stand without brackets: `|i, x| ..`"),
                        (TokenKind::Amp, "a closure gets the value itself: `|x| ..`"),
                        (TokenKind::Mut, "a parameter of a closure only reads: `|x| { let mut own = x; .. }`"),
                    ]);
                    params.push(pname);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect_unless(&TokenKind::Pipe, "`|`", &[(TokenKind::Colon, "the parameters of a closure have no types: `|x| ..`")]);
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
                let bang = self.peek().span;
                if self.at(&TokenKind::Bang) && bang.start == span.end && matches!(self.peek_at(1).kind, TokenKind::LParen | TokenKind::LBracket) {
                    let label = match name.as_str() {
                        "vec" => "a list is `[1, 2, 3]`, and `vec_filled(0.0, n)` has `n` equal values",
                        "format" => "write `f\"{a} and {b}\"`, or `a + \" and \" + b`",
                        "println" | "print" | "eprintln" | "eprint" => "write `io.println(text)` with the parameter `cap io: Io`, or `println(x)` for a look at a value",
                        "assert_eq" => "write `assert(a == b, \"why\")`",
                        "assert_ne" => "write `assert(a != b, \"why\")`",
                        "panic" | "todo" | "unreachable" | "unimplemented" => "write `assert(false, \"why\")` to stop, or give a `T!str` and `ret err(\"why\")`",
                        _ => "remove the `!`",
                    };
                    self.fail(Diagnostic::error("SYN004", format!("there are no macros, so no `{}!`", name), span.merge(bang), label));
                }
                // Check for path `A::B`
                if self.at(&TokenKind::ColonColon) {
                    let mut segs = vec![name];
                    while self.eat(&TokenKind::ColonColon) {
                        let (seg, sp) = self.expect_ident_unless(&[(TokenKind::Lt, "no types stand here, the use tells them: `let v: Vec[u32] = Vec::new();`")]);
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
                let label = match tok.kind {
                    TokenKind::Amp | TokenKind::AndAnd => "there is no `&`: pass `xs` as it is, or `mut xs` if the function changes it",
                    TokenKind::Star if self.is_behind(TokenKind::Star, tok.span) => "a power is `n.pow(2)`, of a float `x.powi(2)` or `x.powf(0.5)`",
                    TokenKind::Star => "there is nothing to dereference: use the name as it is",
                    TokenKind::DotDot => "a range stands in `for i in 0..n` and `xs[a..b]` only",
                    TokenKind::Plus if self.is_behind(TokenKind::Plus, tok.span) => "write `n += 1;`",
                    TokenKind::Semi if self.is_behind(TokenKind::Minus, tok.span) && self.pos > 1 && self.tokens[self.pos - 2].kind == TokenKind::Minus => {
                        "write `n -= 1;`"
                    }
                    TokenKind::Colon if self.peek_at(1).kind == TokenKind::Eq => "a new variable is `let x = 3;`",
                    TokenKind::Colon => "to choose between two values: `if c { a } else { b }`",
                    TokenKind::Fn => "a closure is `|x| x + 1`; `fn` begins a function of its own, outside of this one",
                    TokenKind::Let => "write the other condition as an `if` inside, or use `match`",
                    TokenKind::Unsafe => "no code is `unsafe` here",
                    TokenKind::Use => "`use name;` stands at the top of the file",
                    _ => "a value is missing here",
                };
                self.fail(Diagnostic::error("SYN004", format!("expected a value, found {}", tok.kind.shown()), tok.span, label));
                Expr {
                    kind: ExprKind::Int(0),
                    span: tok.span,
                }
            }
        }
    }

    fn is_behind(&self, kind: TokenKind, span: Span) -> bool {
        self.pos.checked_sub(1).is_some_and(|i| self.tokens[i].kind == kind && self.tokens[i].span.end == span.start)
    }

    /// `3u8` and `0b11` would be read as two values.
    fn no_suffix(&mut self, number: Span) {
        let TokenKind::Ident(word) = &self.peek().kind else { return };
        let at = self.peek().span;
        if at.start != number.end {
            return;
        }
        let (message, label) = if number.end - number.start == 1 && word.starts_with(['b', 'o']) {
            ("a number is decimal or begins with `0x`".to_string(), "write `0xff`".to_string())
        } else {
            let label = match word.strip_prefix(['u', 'i', 'f']) {
                Some("8" | "16" | "32" | "64" | "size") => format!("write `3 as {0}`, or the type at the name: `let x: {0} = 3;`", word),
                _ => "leave it out: `3` is any number, and `3.0` a float".to_string(),
            };
            (format!("a number has no `{}` at its end", word), label)
        };
        self.fail(Diagnostic::error("SYN004", message, at, label));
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
            let cond = self.eat(&TokenKind::If).then(|| self.parse_arm_condition());
            self.expect(&TokenKind::FatArrow, "`=>`");
            let body = self.parse_arm_body();
            let aend = body.span;
            self.eat(&TokenKind::Comma);
            arms.push(MatchArm {
                pattern,
                cond,
                body,
                span: astart.merge(aend),
                form: ArmForm::Arm,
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

    fn parse_arm_condition(&mut self) -> Expr {
        if self.at(&TokenKind::Let) {
            let hint = "the pattern itself goes into the value: `Some(Ok(x)) => ..`";
            self.fail(Diagnostic::error("SYN001", "the condition of an arm has no `let`", self.peek().span, hint));
        }
        self.parse_expr(true)
    }

    /// `p`, or `p | q`.
    fn parse_pattern(&mut self) -> Pattern {
        let first = self.parse_one_pattern();
        let mut span = first.span;
        let mut all = vec![first];
        while self.eat(&TokenKind::Pipe) {
            let next = self.parse_one_pattern();
            span = span.merge(next.span);
            all.push(next);
        }
        if self.at(&TokenKind::OrOr) {
            self.fail(Diagnostic::error("SYN001", "expected `|`, found `||`", self.peek().span, "one `|` stands between two patterns: `1 | 2 => ..`"));
        }
        if all.len() == 1 { all.remove(0) } else { Pattern { kind: PatternKind::Any(all), span } }
    }

    fn parse_one_pattern(&mut self) -> Pattern {
        let start = self.peek().span;
        let from = self.parse_number_pattern();
        let inclusive = self.at(&TokenKind::DotDotEq);
        if inclusive || self.at(&TokenKind::DotDot) {
            self.advance();
            let to = self.parse_number_pattern();
            if to.is_none() {
                self.expect_range_end(from.is_some(), inclusive);
            }
            let span = to.as_ref().map_or(start, |p| start.merge(p.span));
            return Pattern { kind: PatternKind::Range { from: from.map(Box::new), to: to.map(Box::new), inclusive }, span };
        }
        from.unwrap_or_else(|| {
            let kind = self.parse_other_pattern();
            Pattern { kind, span: start.merge(self.tokens[self.pos.saturating_sub(1)].span) }
        })
    }

    /// A number or a byte, if one stands here.
    fn parse_number_pattern(&mut self) -> Option<Pattern> {
        let tok = self.peek().clone();
        let (kind, tokens) = match (tok.kind, &self.peek_at(1).kind) {
            (TokenKind::Int(n), _) => (PatternKind::Int(n), 1),
            (TokenKind::Byte(b), _) => (PatternKind::Byte(b), 1),
            (TokenKind::Minus, TokenKind::Int(n)) => (PatternKind::Int(-n), 2),
            _ => return None,
        };
        let span = (0..tokens).fold(tok.span, |s, _| s.merge(self.advance().span));
        Some(Pattern { kind, span })
    }

    /// Behind the `..` of a pattern stands no number.
    fn expect_range_end(&mut self, has_start: bool, inclusive: bool) {
        let label = match self.peek().kind {
            TokenKind::Ident(_) | TokenKind::LParen => RANGE_ENDS,
            TokenKind::Gt if inclusive => "a space stands before `=>`: `10.. => ..`",
            _ if !has_start => "`..5` has an end, `10..` a start; `_` fits every value",
            _ if inclusive => "a range without an end is `10..`",
            _ => return,
        };
        self.fail(Diagnostic::error("SYN002", format!("expected a number, found {}", self.peek().kind.shown()), self.peek().span, label));
    }

    fn parse_other_pattern(&mut self) -> PatternKind {
        let mut tok = self.advance();
        if let Some(word) = Self::contextual_ident_name(&tok.kind) {
            tok.kind = TokenKind::Ident(word.to_string());
        }
        let label = match tok.kind {
            TokenKind::True => return PatternKind::Bool(true),
            TokenKind::False => return PatternKind::Bool(false),
            TokenKind::Str(s) => return PatternKind::Str(s),
            TokenKind::Ident(ref s) if s == "_" => return PatternKind::Wildcard,
            TokenKind::Ident(ref s) if s == "ref" && matches!(self.peek().kind, TokenKind::Ident(_) | TokenKind::Mut) => {
                "leave out `ref`: a name in a pattern lends the value where it can"
            }
            TokenKind::Ident(name) => return self.parse_name_pattern(name),
            TokenKind::Amp | TokenKind::AndAnd => "leave out the `&`: a pattern looks through a borrowed value by itself",
            TokenKind::Mut => "the name only reads: write `let mut own = x;` first in the arm",
            TokenKind::Float(_) => "a float is compared in a condition: `x if x < 1.5 => ..`",
            TokenKind::LParen => NO_TUPLES,
            TokenKind::LBracket => "a list has no pattern: `match xs.len { 0 => .., _ => f(xs[0]) }`",
            TokenKind::Pipe => "a `|` stands only between two patterns",
            _ => "a number, a byte, text, `true`, `false`, a variant, a name or `_`",
        };
        self.fail(Diagnostic::error("SYN002", format!("expected a pattern, found {}", tok.kind.shown()), tok.span, label));
        PatternKind::Wildcard
    }

    fn parse_name_pattern(&mut self, name: String) -> PatternKind {
        let (enum_name, variant) = if self.eat(&TokenKind::ColonColon) { (Some(name), self.expect_ident().0) } else { (None, name) };
        if self.eat(&TokenKind::LParen) {
            if self.at(&TokenKind::RParen) {
                let hint = format!("`{0}(_)` fits every value in it, and `{0}` one that holds nothing", variant);
                self.fail(Diagnostic::error("SYN002", "expected a pattern, found `)`", self.peek().span, hint));
            }
            let of = Some(Box::new(self.parse_pattern()));
            self.expect_unless(&TokenKind::RParen, "`)`", &[
                (TokenKind::Comma, "a variant holds one value: put several into a struct"),
                (TokenKind::If, "the condition stands behind the whole pattern: `Some(n) if n > 3 => ..`"),
            ]);
            return PatternKind::Variant { enum_name, variant, of };
        }
        let label = match self.peek().kind {
            TokenKind::At => "write a condition: `x if x >= 1 && x <= 5 => ..`",
            TokenKind::LBrace => "a pattern gives the whole value: `Some(p) => f(p.x, p.y)`",
            TokenKind::DotDot | TokenKind::DotDotEq => RANGE_ENDS,
            _ if enum_name.is_some() => return PatternKind::Variant { enum_name, variant, of: None },
            _ => return PatternKind::Name(variant),
        };
        self.fail(Diagnostic::error("SYN001", format!("a pattern has no {}", self.peek().kind.shown()), self.peek().span, label));
        PatternKind::Wildcard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmt::{FmtMode, format_source};
    use crate::lexer::{lex, lex_all};

    fn sources() -> Vec<(String, String)> {
        let mut paths = Vec::new();
        let mut dirs: Vec<_> = ["tests/conformance", "examples", "benchmarks", "stdlib/verified", "stdlib/std"]
            .map(|dir| std::path::PathBuf::from(format!("{}/../{}", env!("CARGO_MANIFEST_DIR"), dir)))
            .into();
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(dir).expect("the folder is there").map(|f| f.unwrap().path()) {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "smp") {
                    paths.push(path);
                }
            }
        }
        paths.sort();
        paths.into_iter().map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap())).collect()
    }

    fn parse(tokens: Vec<Token>) -> (Program, Vec<Diagnostic>) {
        let mut p = Parser::new(tokens);
        let prog = p.parse_program();
        (prog, p.diags)
    }

    /// Reading must end, whatever is missing: a loop that waits for a `}` has to see the end of the file.
    #[test]
    fn a_broken_file_ends_and_has_few_errors() {
        let (done, ended) = std::sync::mpsc::channel();
        let now = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let place = now.clone();
        std::thread::spawn(move || {
            for (n, (file, src)) in sources().into_iter().enumerate() {
                let tokens = lex(&src).0;
                let items = parse(tokens.clone()).0.items.len();
                for i in (n % 23..tokens.len() - 1).step_by(23) {
                    *place.lock().unwrap() = format!("{} at token {} of {}", file, i, tokens.len());
                    parse(tokens[..i].iter().chain(tokens.last()).cloned().collect());
                    let without: Vec<Token> = tokens[..i].iter().chain(&tokens[i + 1..]).cloned().collect();
                    let mut twice = tokens.clone();
                    twice.insert(i, tokens[i].clone());
                    for broken in [without, twice] {
                        let before = parse(tokens.clone()).1.len();
                        let errors = parse(broken).1.len();
                        // Without the `{` of a `spec`, each of its signatures looks like a function.
                        assert!(errors <= before + 4, "{} errors in {} items: {}", errors, items, place.lock().unwrap());
                    }
                }
            }
            done.send(()).unwrap();
        });
        let result = ended.recv_timeout(std::time::Duration::from_secs(240));
        assert!(result.is_ok(), "does not end or panicked: {}", now.lock().map(|s| s.clone()).unwrap_or_else(|e| e.into_inner().clone()));
    }

    /// The program without its places in the text.
    fn tree(prog: &Program) -> String {
        let all = format!("{:#?}", prog);
        all.lines().filter(|l| !["start: ", "end: "].iter().any(|p| l.trim_start().strip_prefix(p).is_some_and(|n| n.trim_end_matches(',').parse::<usize>().is_ok()))).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn what_the_formatter_writes_is_read_as_the_same() {
        let mut wrong = Vec::new();
        for (file, src) in sources() {
            let (prog, errors) = parse(lex(&src).0);
            if !errors.is_empty() {
                continue;
            }
            for mode in [FmtMode::Compact, FmtMode::Human] {
                let text = format_source(&prog, &src, mode);
                let (again, errors) = parse(lex(&text).0);
                let (before, after) = (tree(&prog), tree(&again));
                if let Some(e) = errors.first() {
                    wrong.push(format!("{} ({:?}): {}\n{}", file, mode, e.message, text[..e.span.end].lines().next_back().unwrap_or("")));
                } else if let Some((n, (a, b))) = before.lines().zip(after.lines()).enumerate().find(|(_, (a, b))| a != b) {
                    let near = before.lines().take(n).skip(n.saturating_sub(12)).collect::<Vec<_>>().join("\n");
                    wrong.push(format!("{} ({:?}): `{}` is read back as `{}` after\n{}", file, mode, a.trim(), b.trim(), near));
                } else if text != format_source(&again, &text, mode) {
                    wrong.push(format!("{} ({:?}): the second time gives another text", file, mode));
                }
                let kept = lex_all(&text).comments.len();
                if mode == FmtMode::Human && kept != lex_all(&src).comments.len() {
                    wrong.push(format!("{}: {} of {} comments", file, kept, lex_all(&src).comments.len()));
                }
                assert!(!text.contains(EACH_AT) && !text.contains(EACH_IN), "{}: {}", file, text);
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong[..wrong.len().min(12)].join("\n\n"));
    }

    #[test]
    fn the_index_beside_the_element_is_the_loop_over_the_indexes() {
        let read = |body: &str| {
            let (prog, errors) = parse(lex(&format!("fn f(xs: []u32, mut out: []u32) {{ {} }}", body)).0);
            assert!(errors.is_empty(), "{}", errors[0].message);
            tree(&prog)
        };
        assert_eq!(read("for i, x in xs { out[i] = x; }"), read("for i in 0..xs.len { let x = xs[i]; out[i] = x; }"));
    }

    #[test]
    fn a_loop_that_takes_a_list_goes_from_its_first_element_to_the_last() {
        let read = |body: &str| {
            let (prog, errors) = parse(lex(&format!("fn f(move xs: Vec[str]) {{ {} ret; }}", body)).0);
            assert!(errors.is_empty(), "{}", errors[0].message);
            tree(&prog)
        };
        let by_hand = "{ let mut __of_x = xs; __of_x.reverse(); for i in 0..__of_x.len { let mut x = __of_x.pop().unwrap(); g(move x); } }";
        assert_eq!(read("for i, mut x in move xs { g(move x); }"), read(by_hand));
    }

    #[test]
    fn a_byte_stays_a_byte() {
        for body in ["(97) as u8", "b'a'", "b'\\''", "b'\"'", "b'\\x07'", "-b'a'", "b'\\n'.max(b' ')", "match x{b'\\0'=>1,_=>b'z'}", "b'9'-b'0' as u8"] {
            let src = format!("fn f(x:u8)u8{{ret {}}}", body);
            let (prog, errors) = parse(lex(&src).0);
            assert!(errors.is_empty(), "{}", errors[0].message);
            assert_eq!(format_source(&prog, &src, FmtMode::Compact), src.replace("(97)", "97"));
        }
    }

    #[test]
    fn patterns_are_written_as_they_are_read() {
        for pattern in [
            "1|2", "b' '|b'\\t'", "\"a\"|\"b\"", "0..=9", "-5..5", "..=-1", "..3", "b'a'..=b'z'|b'_'", "Kind::A|Kind::B", "Some(1..=9|20)", "Some(Ok(v))", "Some(10..)",
            "Err(\"gone\")|Ok(Shape::Circle(1..|0))", "v if v>3", "Some(v) if v>3&&g(v)", "10.. ", "0|10.. if a",
        ] {
            let short = format!("fn f(x:u8)u8{{ret match x{{{}=>1,_=>0}}}}", pattern);
            let (prog, errors) = parse(lex(&short).0);
            assert!(errors.is_empty(), "{}: {}", pattern, errors[0].message);
            assert_eq!(format_source(&prog, &short, FmtMode::Compact), short);
            let long = format_source(&prog, &short, FmtMode::Human);
            assert_eq!(format_source(&parse(lex(&long).0).0, &long, FmtMode::Compact), short, "{}", long);
        }
        let src = "fn f(x: i32?) i32 {\n  while let Some(1 | 5..) = x {\n    ret 1;\n  }\n  let Ok(v) | Err(v) = g(x) else {\n    ret 2;\n  };\n  ret match x {\n    Some(v) if v > 3 => v,\n    _ => 0,\n  };\n}\n";
        let (prog, errors) = parse(lex(src).0);
        assert!(errors.is_empty(), "{}", errors[0].message);
        assert_eq!(format_source(&prog, src, FmtMode::Human), src);
    }

    #[test]
    fn the_human_form_keeps_comments_and_empty_lines() {
        let src = "// what it is\nmod a; // name\n\n// first\n// second\n\n@total\nfn f(x: u32) u32 { // why\n  let y = (x + 1) as u8; // small\n\n\n  // then\n  if y > 3 { ret -(x - 1).max(2); /* early */ }\n  g(x);\n  ret match x { 0 => 1, /* odd */ 1 => 2, _ => 3 };\n  // last\n}\n// end\n";
        let want = "// what it is\nmod a; // name\n\n// first\n// second\n\n@total\nfn f(x: u32) u32 { // why\n  let y = (x + 1) as u8; // small\n\n  // then\n  if y > 3 {\n    ret -(x - 1).max(2); /* early */\n  }\n  g(x);\n  ret match x {\n    0 => 1, /* odd */\n    1 => 2,\n    _ => 3,\n  };\n  // last\n}\n// end\n";
        let (prog, errors) = parse(lex(src).0);
        assert!(errors.is_empty());
        assert_eq!(format_source(&prog, src, FmtMode::Human), want);
        assert_eq!(format_source(&prog, src, FmtMode::Compact), "mod a;@total fn f(x:u32)u32{let y=(x+1) as u8;if y>3{ret -(x-1).max(2)}g(x);ret match x{0=>1,1=>2,_=>3}}");
    }

    #[test]
    fn brackets_stand_where_they_say_something() {
        let line = |x: &str| format!("fn f() {{\n  let x = {};\n}}\n", x);
        for (text, want) in [
            ("((a + (b * c)) - (d / 2))", "a + b * c - d / 2"),
            ("((a < (b + 1)) && ((c != (d - 1)) && e))", "a < b + 1 && (c != d - 1 && e)"),
            ("a & b == 0", "(a & b) == 0"),
            ("a << 2 + b", "a << (2 + b)"),
            ("a && b || c", "(a && b) || c"),
        ] {
            let (prog, _) = parse(lex(&line(text)).0);
            assert_eq!(format_source(&prog, &line(text), FmtMode::Human), line(want));
        }
        for text in [
            "a - b - c", "a - (b - c)", "(a + b) * c", "a * (b / c)", "a * b % c", "a && b && c", "a || b || c", "(a & b) == 0", "a & (b == 0)", "(a >> 3) & 7",
            "(a + b) >> 8", "(a << 2) + b", "a ^ b ^ c", "(a ^ b) | c", "(a << b) << c", "(a < b) == c", "-(a + b) * c", "!(a && b)", "(a + 1) as u8 * b",
        ] {
            let (prog, _) = parse(lex(&line(text)).0);
            assert_eq!(format_source(&prog, &line(text), FmtMode::Human), line(text));
        }
    }

    #[test]
    fn a_loop_keeps_its_attribute() {
        let src = "fn f(xs: []f32) {\n  let mut s = 0.0;\n  // all\n  @lanes for x in xs { s += x; } // done\n  @lanes\n  for i in 0..3 { s -= xs[i]; }\n}\n";
        let want = "fn f(xs: []f32) {\n  let mut s = 0.0;\n  // all\n  @lanes\n  for x in xs {\n    s += x;\n  } // done\n  @lanes\n  for i in 0..3 {\n    s -= xs[i];\n  }\n}\n";
        let (prog, errors) = parse(lex(src).0);
        assert!(errors.is_empty());
        assert_eq!(format_source(&prog, src, FmtMode::Human), want);
        assert_eq!(format_source(&prog, src, FmtMode::Compact), "fn f(xs:[]f32){let mut s=0.0;@lanes for x in xs{s+=x}@lanes for i in 0..3{s-=xs[i]}}");
    }

    #[test]
    fn an_error_says_what_to_write() {
        let lanes = "write `@lanes for .. { s += x; }`: the float sums of the loop are added up in eight parts";
        for (src, code, message, label) in [
            ("fn f(xs: Vec<f32>) {}", "SYN001", "the types of `Vec` stand in square brackets", "write `Vec[T]`"),
            ("fn f(n: u32) u32 { ret (n; }", "SYN001", "expected `)`, found `;`", "expected `)`"),
            ("fn f() { let x: f32 = 1.0; ", "SYN001", "expected `}`, found the end of the file", "expected `}`"),
            ("fn f(x: u32) u32 { return x; }", "SYN004", "`return` is written `ret`", "write `ret`"),
            ("struct S { pub a: u32, b: u32 }", "SYN004", "a field has no `pub`: who sees the struct sees its fields", "leave it out"),
            ("test \"adds up\" { assert(true, \"\"); }", "SYN004", "the name of a test is a name, not a text", "write `t_adds_up`"),
            ("module a;", "SYN003", "expected a function or another item, found `module`", "the first line of a file is `mod name;`"),
            ("fn f() { @lanes while g() { } }", "SYN001", "expected a `for` loop after `@lanes`, found `while`", lanes),
            ("fn f(xs: []f32) { @simd for x in xs { } }", "SYN001", "a loop has no attribute `@simd`", lanes),
            ("fn f() { g(); @total fn h() { }", "SYN001", "expected `}` before `@`", "this cannot stand in a block"),
            // Habits from other languages.
            ("fn f() { let a = [0u8; 4]; }", "SYN004", "a number has no `u8` at its end", "write `3 as u8`, or the type at the name: `let x: u8 = 3;`"),
            ("fn f() { let a = 1.5f; }", "SYN004", "a number has no `f` at its end", "leave it out: `3` is any number, and `3.0` a float"),
            ("fn f() { let a = 0b11; }", "SYN004", "a number is decimal or begins with `0x`", "write `0xff`"),
            ("fn f() { let (a, b) = g(); }", "SYN002", "expected a name, found `(`", NO_TUPLES),
            ("fn f() { let a = (1, 2); }", "SYN001", "expected `)`, found `,`", NO_TUPLES),
            ("fn f() (u32, u32) { }", "SYN002", "expected a name, found `(`", NO_TUPLES),
            ("fn f() { let a = b.0; }", "SYN002", "expected a name, found `0`", NO_TUPLES),
            ("fn f() { let P { a, b } = p; }", "SYN001", "expected `=`, found `{`", "take the fields one by one: `let x = p.x;`"),
            ("fn f() { let x: u32; }", "SYN001", "expected `=`, found `;`", "a variable has a value from the start: `let mut x: u32 = 0;`"),
            ("fn f() { x := 3; }", "SYN004", "expected a value, found `:`", "a new variable is `let x = 3;`"),
            ("fn f() { let a = c ? 1 : 2; }", "SYN004", "expected a value, found `:`", "to choose between two values: `if c { a } else { b }`"),
            ("fn f() { let a = if c { 1 }; }", "SYN001", "expected `else` in if-expression, found `;`", "an `if` that gives a value needs one for the other case too"),
            ("fn f() { n++; }", "SYN004", "expected a value, found `+`", "write `n += 1;`"),
            ("fn f() { n--; }", "SYN004", "expected a value, found `;`", "write `n -= 1;`"),
            ("fn f() { let a = n ** 2; }", "SYN004", "expected a value, found `*`", "a power is `n.pow(2)`, of a float `x.powi(2)` or `x.powf(0.5)`"),
            ("fn f() { let a = b and c; }", "SYN004", "`and` is written `&&`", "write `&&`"),
            ("fn f() { switch n { } }", "SYN004", "there is no `switch`", "write `match n { 1 => a(), 2 => b(), _ => c() }`"),
            ("fn f() { try g(); }", "SYN004", "there is no `try`", "a `?` behind the call hands an error on: `let x = f()?;`"),
            ("fn f() { loop { break; } }", "SYN004", "`loop` is written `while true`", "write `while true`"),
            ("fn f() { let g = |x: u32| x; }", "SYN001", "expected `|`, found `:`", "the parameters of a closure have no types: `|x| ..`"),
            ("fn f() { let g = xs.iter().map(|(i, x)| x); }", "SYN002", "expected a name, found `(`", "two values stand without brackets: `|i, x| ..`"),
            ("fn f() { let v = Vec::<u32>::new(); }", "SYN002", "expected a name, found `<`", "no types stand here, the use tells them: `let v: Vec[u32] = Vec::new();`"),
            ("fn f() { for i in (0..n).rev() { } }", "SYN001", "expected `)`, found `..`", "a range has no brackets and no methods. To count down: `for i in 0..n { let k = n - 1 - i; .. }`"),
            ("fn f() { match n { 1 || 2 => 3, _ => 0 }; }", "SYN001", "expected `|`, found `||`", "one `|` stands between two patterns: `1 | 2 => ..`"),
            ("fn f() { match n { | 1 | 2 => 3, _ => 0 }; }", "SYN002", "expected a pattern, found `|`", "a `|` stands only between two patterns"),
            ("fn f() { match n { 1..=N => 3, _ => 0 }; }", "SYN002", "expected a number, found `N`", RANGE_ENDS),
            ("fn f() { match n { N..5 => 3, _ => 0 }; }", "SYN001", "a pattern has no `..`", RANGE_ENDS),
            ("fn f() { match n { 1..=> 3, _ => 0 }; }", "SYN002", "expected a number, found `>`", "a space stands before `=>`: `10.. => ..`"),
            ("fn f() { match n { 1.5 => 3, _ => 0 }; }", "SYN002", "expected a pattern, found `1.5`", "a float is compared in a condition: `x if x < 1.5 => ..`"),
            ("fn f() { match n { x @ 1..=5 => x, _ => 0 }; }", "SYN001", "a pattern has no `@`", "write a condition: `x if x >= 1 && x <= 5 => ..`"),
            ("fn f() { match o { Some(ref x) => 1, _ => 0 }; }", "SYN002", "expected a pattern, found `ref`", "leave out `ref`: a name in a pattern lends the value where it can"),
            ("fn f() { match o { Some(mut x) => 1, _ => 0 }; }", "SYN002", "expected a pattern, found `mut`", "the name only reads: write `let mut own = x;` first in the arm"),
            ("fn f() { match o { Some(&x) => 1, _ => 0 }; }", "SYN002", "expected a pattern, found `&`", "leave out the `&`: a pattern looks through a borrowed value by itself"),
            ("fn f() { match o { Some(P { x, y }) => 1, _ => 0 }; }", "SYN001", "a pattern has no `{`", "a pattern gives the whole value: `Some(p) => f(p.x, p.y)`"),
            ("fn f() { match o { Some(a, b) => 1, _ => 0 }; }", "SYN001", "expected `)`, found `,`", "a variant holds one value: put several into a struct"),
            ("fn f() { match o { Some() => 1, _ => 0 }; }", "SYN002", "expected a pattern, found `)`", "`Some(_)` fits every value in it, and `Some` one that holds nothing"),
            ("fn f() { match xs { [a, b, ..] => 1, _ => 0 }; }", "SYN002", "expected a pattern, found `[`", "a list has no pattern: `match xs.len { 0 => .., _ => f(xs[0]) }`"),
            ("fn f() { match (a, b) { _ => 0 }; }", "SYN001", "expected `)`, found `,`", NO_TUPLES),
            ("fn f() { match a { (1, 2) => 0, _ => 1 }; }", "SYN002", "expected a pattern, found `(`", NO_TUPLES),
            ("fn f() { match o { Some(n if n > 3) => 1, _ => 0 }; }", "SYN001", "expected `)`, found `if`", "the condition stands behind the whole pattern: `Some(n) if n > 3 => ..`"),
            ("fn f() { match o { Some(r) if let Ok(x) = r => 1, _ => 0 }; }", "SYN001", "the condition of an arm has no `let`", "the pattern itself goes into the value: `Some(Ok(x)) => ..`"),
            ("fn f() { pub const N: u32 = 3; }", "SYN004", "a `const` inside a function has no `pub`", "leave it out"),
            ("fn f() { let a = format!(\"{}\", n); }", "SYN004", "there are no macros, so no `format!`", "write `f\"{a} and {b}\"`, or `a + \" and \" + b`"),
        ] {
            let (_, errors) = parse(lex(src).0);
            let e = &errors[0];
            assert_eq!((errors.len(), e.code.as_str(), e.message.as_str(), e.label.as_str()), (1, code, message, label), "{}", src);
        }
    }
}
