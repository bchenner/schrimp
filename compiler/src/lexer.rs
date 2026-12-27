use crate::span::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Mod,
    Use,
    Pub,
    Type,
    Struct,
    Enum,
    Trait,
    Impl,
    Fn,
    Gpu,
    Spec,
    Sealed,
    Cap,
    Let,
    Mut,
    Move,
    Out,
    If,
    Else,
    Match,
    For,
    In,
    While,
    Loop,
    Ret,
    Break,
    Cont,
    True,
    False,
    Unsafe,
    Extern,
    Comptime,
    Test,
    Req,
    Ens,
    Inv,
    As,
    Const,
    Plugin,
    Interface,
    Supervise,
    Declare,

    // Identifiers & Literals
    Ident(String),
    Int(i128),
    Float(f64),
    Str(String),
    Byte(u8),

    // Delimiters
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,

    // Punctuation & Operators
    Comma,
    Colon,
    ColonColon,
    Semi,
    Dot,
    DotDot,
    DotDotEq,
    At,
    Question,
    Bang,
    Arrow,      // ->
    FatArrow,   // =>
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AndAnd,
    OrOr,
    Amp,
    Pipe,
    Caret,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    Shl,
    Shr,
    ShlEq,
    ShrEq,

    Eof,
}

impl TokenKind {
    /// How an error message names it.
    pub fn shown(&self) -> String {
        use TokenKind::*;
        let text = match self {
            Ident(n) => n,
            Int(n) => return format!("`{}`", n),
            Float(x) => return format!("`{:?}`", x),
            Str(_) => return "a text".to_string(),
            Byte(b) => return format!("`{}`", byte_text(*b)),
            Eof => return "the end of the file".to_string(),
            Mod => "mod", Use => "use", Pub => "pub", Type => "type", Struct => "struct", Enum => "enum", Trait => "trait",
            Impl => "impl", Fn => "fn", Gpu => "gpu", Spec => "spec", Sealed => "sealed", Cap => "cap", Let => "let",
            Mut => "mut", Move => "move", Out => "out", If => "if", Else => "else", Match => "match", For => "for", In => "in",
            While => "while", Loop => "loop", Ret => "ret", Break => "break", Cont => "cont", True => "true", False => "false",
            Unsafe => "unsafe", Extern => "extern", Comptime => "comptime", Test => "test", Req => "req", Ens => "ens",
            Inv => "inv", As => "as", Const => "const", Plugin => "plugin", Interface => "interface", Supervise => "supervise",
            Declare => "declare",
            LParen => "(", RParen => ")", LBrace => "{", RBrace => "}", LBracket => "[", RBracket => "]",
            Comma => ",", Colon => ":", ColonColon => "::", Semi => ";", Dot => ".", DotDot => "..", DotDotEq => "..=",
            At => "@", Question => "?", Bang => "!", Arrow => "->", FatArrow => "=>", Plus => "+", Minus => "-", Star => "*",
            Slash => "/", Percent => "%", Eq => "=", EqEq => "==", BangEq => "!=", Lt => "<", LtEq => "<=", Gt => ">",
            GtEq => ">=", AndAnd => "&&", OrOr => "||", Amp => "&", Pipe => "|", Caret => "^", PlusEq => "+=", MinusEq => "-=",
            StarEq => "*=", SlashEq => "/=", PercentEq => "%=", AmpEq => "&=", PipeEq => "|=", CaretEq => "^=", Shl => "<<",
            Shr => ">>", ShlEq => "<<=", ShrEq => ">>=",
        };
        format!("`{}`", text)
    }
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// The value of an integer literal. One that no Schrimp integer type can hold is an error at the
/// literal, never a different value: `u64::MAX` is the largest, a leading `-` is a separate token.
fn int_literal(digits: &str, radix: u32, span: Span, diags: &mut Vec<Diagnostic>) -> i128 {
    match u64::from_str_radix(digits, radix) {
        Ok(v) => i128::from(v),
        Err(_) => {
            let why = if digits.is_empty() { "has no digits" } else { "does not fit in any integer type" };
            diags.push(Diagnostic::error(
                "LEX004",
                format!("integer literal {}", why),
                span,
                "the largest integer literal is 18446744073709551615 (0xffffffffffffffff, `u64`)",
            ));
            0
        }
    }
}

fn float_literal(text: &str, span: Span, diags: &mut Vec<Diagnostic>) -> f64 {
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() => v,
        parsed => {
            let why = if parsed.is_ok() { "is too large for `f64`" } else { "is malformed" };
            diags.push(Diagnostic::error(
                "LEX005",
                format!("float literal `{}` {}", text, why),
                span,
                "write a finite literal such as `1.5` or `1e300`",
            ));
            0.0
        }
    }
}

/// `b'a'`, the way the formatter writes it.
pub fn byte_text(b: u8) -> String {
    match b {
        b'"' => "b'\"'".to_string(),
        b'\0' => "b'\\0'".to_string(),
        _ => format!("b'{}'", b.escape_ascii()),
    }
}

/// The byte between the quotes of `b'a'`.
fn byte_between(text: &[u8]) -> Option<u8> {
    match text {
        [b @ b' '..=b'~'] if *b != b'\\' => Some(*b),
        [b'\\', b'n'] => Some(b'\n'),
        [b'\\', b'r'] => Some(b'\r'),
        [b'\\', b't'] => Some(b'\t'),
        [b'\\', b'0'] => Some(b'\0'),
        [b'\\', b @ (b'\\' | b'\'' | b'"')] => Some(*b),
        [b'\\', b'x', high, low] => {
            let digit = |c: &u8| char::from(*c).to_digit(16);
            u8::try_from(digit(high)? * 16 + digit(low)?).ok()
        }
        _ => None,
    }
}

/// Reads what begins with the quote at `quote`, up to the closing one in the same line. `None` if there is none.
fn quoted_byte(src: &str, start: usize, quote: usize, diags: &mut Vec<Diagnostic>) -> Option<(TokenKind, usize)> {
    let bytes = src.as_bytes();
    let mut end = quote + 1;
    while *bytes.get(end)? != b'\'' {
        if bytes[end] == b'\n' {
            return None;
        }
        end += if bytes[end] == b'\\' && bytes.get(end + 1) != Some(&b'\n') { 2 } else { 1 };
    }
    let text = &src[quote + 1..end];
    let byte = byte_between(text.as_bytes());
    let span = Span::new(start, end + 1);
    if start == quote {
        let hint = "a byte is `b'a'`, a text is `\"a\"`";
        diags.push(Diagnostic::error("LEX006", "nothing stands between two `'` alone", span, hint));
        return Some((byte.map_or(TokenKind::Str(text.to_string()), TokenKind::Byte), end + 1));
    }
    if byte.is_none() {
        let hint = if text.chars().count() == 1 && !text.is_ascii() {
            format!("such a character has {} bytes: compare it as a text, `\"{}\"`", text.len(), text)
        } else {
            "one ASCII character or an escape: `b'a'`, `b'\\n'`, `b'\\\\'`, `b'\\''`, `b'\\0'`, `b'\\xff'`".to_string()
        };
        diags.push(Diagnostic::error("LEX006", "this is not one byte", span, hint));
    }
    Some((TokenKind::Byte(byte.unwrap_or(0)), end + 1))
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub diags: Vec<Diagnostic>,
    pub comments: Vec<Span>,
}

pub fn lex(src: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let all = lex_all(src);
    (all.tokens, all.diags)
}

pub fn lex_all(src: &str) -> Lexed {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    let mut diags = Vec::new();
    let mut comments = Vec::new();

    while i < len {
        let b = bytes[i];
        // Skip whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            comments.push(Span::new(start, i));
            continue;
        }
        // Block comment (nestable)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i + 1 < len && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                diags.push(Diagnostic::error(
                    "LEX001",
                    "unterminated block comment",
                    Span::new(start, len),
                    "expected `*/`",
                ));
                break;
            }
            comments.push(Span::new(start, i));
            continue;
        }

        let start = i;

        // String literal
        if b == b'"' {
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'"' {
                    i += 1;
                    closed = true;
                    break;
                }
                if c == b'\\' && i + 1 < len {
                    i += 1;
                    match bytes[i] {
                        b'n' => val.push('\n'),
                        b'r' => val.push('\r'),
                        b't' => val.push('\t'),
                        b'\\' => val.push('\\'),
                        b'"' => val.push('"'),
                        b'0' => val.push('\0'),
                        other => {
                            val.push(other as char);
                        }
                    }
                    i += 1;
                } else {
                    let ch = src[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                diags.push(Diagnostic::error(
                    "LEX002",
                    "unterminated string literal",
                    Span::new(start, i),
                    "missing closing `\"`",
                ));
            }
            tokens.push(Token {
                kind: TokenKind::Str(val),
                span: Span::new(start, i),
            });
            continue;
        }

        // Byte literal
        let quote = i + usize::from(b == b'b');
        if bytes.get(quote) == Some(&b'\'') {
            if let Some((kind, end)) = quoted_byte(src, start, quote, &mut diags) {
                i = end;
                tokens.push(Token { kind, span: Span::new(start, i) });
                continue;
            }
            if quote > start {
                i = quote + 1;
                let held = if bytes.get(i) == Some(&b'\\') { 2 } else { 1 };
                i += src[i..].chars().take(held).take_while(|c| !matches!(c, '\n' | '\r')).map(char::len_utf8).sum::<usize>();
                let hint = "a byte is `b'a'`, a quote is `b'\\''`";
                diags.push(Diagnostic::error("LEX006", "a byte without its closing `'`", Span::new(start, i), hint));
                tokens.push(Token { kind: TokenKind::Byte(0), span: Span::new(start, i) });
                continue;
            }
        }

        // Number literal (int or float; supports 0x hex and _ separators)
        if b.is_ascii_digit() {
            if b == b'0' && i + 1 < len && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
                i += 2;
                let hex_start = i;
                while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                let cleaned: String = src[hex_start..i].chars().filter(|&c| c != '_').collect();
                let val = int_literal(&cleaned, 16, Span::new(start, i), &mut diags);
                tokens.push(Token {
                    kind: TokenKind::Int(val),
                    span: Span::new(start, i),
                });
                continue;
            }
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            let mut is_float = false;
            if i < len && bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                is_float = true;
                i += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            let cleaned: String = src[start..i].chars().filter(|&c| c != '_').collect();
            let kind = if is_float {
                TokenKind::Float(float_literal(&cleaned, Span::new(start, i), &mut diags))
            } else {
                TokenKind::Int(int_literal(&cleaned, 10, Span::new(start, i), &mut diags))
            };
            tokens.push(Token {
                kind,
                span: Span::new(start, i),
            });
            continue;
        }

        // Identifiers & keywords
        if b.is_ascii_alphabetic() || b == b'_' {
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            let kind = match word {
                "mod" => TokenKind::Mod,
                "use" => TokenKind::Use,
                "pub" => TokenKind::Pub,
                "type" => TokenKind::Type,
                "struct" => TokenKind::Struct,
                "enum" => TokenKind::Enum,
                "trait" => TokenKind::Trait,
                "impl" => TokenKind::Impl,
                "fn" => TokenKind::Fn,
                "gpu" => TokenKind::Gpu,
                "spec" => TokenKind::Spec,
                "sealed" => TokenKind::Sealed,
                "cap" => TokenKind::Cap,
                "let" => TokenKind::Let,
                "mut" => TokenKind::Mut,
                "move" => TokenKind::Move,
                "out" => TokenKind::Out,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "match" => TokenKind::Match,
                "for" => TokenKind::For,
                "in" => TokenKind::In,
                "while" => TokenKind::While,
                "loop" => TokenKind::Loop,
                "ret" => TokenKind::Ret,
                "break" => TokenKind::Break,
                "cont" => TokenKind::Cont,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                "unsafe" => TokenKind::Unsafe,
                "extern" => TokenKind::Extern,
                "comptime" => TokenKind::Comptime,
                "test" => TokenKind::Test,
                "req" => TokenKind::Req,
                "ens" => TokenKind::Ens,
                "inv" => TokenKind::Inv,
                "as" => TokenKind::As,
                "const" => TokenKind::Const,
                "plugin" => TokenKind::Plugin,
                "interface" => TokenKind::Interface,
                "supervise" => TokenKind::Supervise,
                "declare" => TokenKind::Declare,
                _ => TokenKind::Ident(word.to_string()),
            };
            tokens.push(Token {
                kind,
                span: Span::new(start, i),
            });
            continue;
        }

        // Multi-char & single-char punctuation
        let next = if i + 1 < len { bytes[i + 1] } else { 0 };
        let (kind, adv) = match (b, next) {
            (b':', b':') => (TokenKind::ColonColon, 2),
            (b'.', b'.') => {
                if i + 2 < len && bytes[i + 2] == b'=' {
                    (TokenKind::DotDotEq, 3)
                } else {
                    (TokenKind::DotDot, 2)
                }
            }
            (b'-', b'>') => (TokenKind::Arrow, 2),
            (b'=', b'>') => (TokenKind::FatArrow, 2),
            (b'=', b'=') => (TokenKind::EqEq, 2),
            (b'!', b'=') => (TokenKind::BangEq, 2),
            (b'<', b'<') | (b'>', b'>') => {
                let assigns = i + 2 < len && bytes[i + 2] == b'=';
                match (b, assigns) {
                    (b'<', false) => (TokenKind::Shl, 2),
                    (b'<', true) => (TokenKind::ShlEq, 3),
                    (_, false) => (TokenKind::Shr, 2),
                    (_, true) => (TokenKind::ShrEq, 3),
                }
            }
            (b'<', b'=') => (TokenKind::LtEq, 2),
            (b'>', b'=') => (TokenKind::GtEq, 2),
            (b'&', b'&') => (TokenKind::AndAnd, 2),
            (b'|', b'|') => (TokenKind::OrOr, 2),
            (b'+', b'=') => (TokenKind::PlusEq, 2),
            (b'-', b'=') => (TokenKind::MinusEq, 2),
            (b'*', b'=') => (TokenKind::StarEq, 2),
            (b'/', b'=') => (TokenKind::SlashEq, 2),
            (b'%', b'=') => (TokenKind::PercentEq, 2),
            (b'&', b'=') => (TokenKind::AmpEq, 2),
            (b'|', b'=') => (TokenKind::PipeEq, 2),
            (b'^', b'=') => (TokenKind::CaretEq, 2),
            (b'(', _) => (TokenKind::LParen, 1),
            (b')', _) => (TokenKind::RParen, 1),
            (b'{', _) => (TokenKind::LBrace, 1),
            (b'}', _) => (TokenKind::RBrace, 1),
            (b'[', _) => (TokenKind::LBracket, 1),
            (b']', _) => (TokenKind::RBracket, 1),
            (b',', _) => (TokenKind::Comma, 1),
            (b':', _) => (TokenKind::Colon, 1),
            (b';', _) => (TokenKind::Semi, 1),
            (b'.', _) => (TokenKind::Dot, 1),
            (b'@', _) => (TokenKind::At, 1),
            (b'?', _) => (TokenKind::Question, 1),
            (b'!', _) => (TokenKind::Bang, 1),
            (b'+', _) => (TokenKind::Plus, 1),
            (b'-', _) => (TokenKind::Minus, 1),
            (b'*', _) => (TokenKind::Star, 1),
            (b'/', _) => (TokenKind::Slash, 1),
            (b'%', _) => (TokenKind::Percent, 1),
            (b'=', _) => (TokenKind::Eq, 1),
            (b'<', _) => (TokenKind::Lt, 1),
            (b'>', _) => (TokenKind::Gt, 1),
            (b'&', _) => (TokenKind::Amp, 1),
            (b'|', _) => (TokenKind::Pipe, 1),
            (b'^', _) => (TokenKind::Caret, 1),
            _ => {
                diags.push(Diagnostic::error(
                    "LEX003",
                    format!("unexpected character `{}`", b as char),
                    Span::new(start, i + 1),
                    if b == b'#' { "a comment begins with `//`" } else { "invalid token" },
                ));
                i += 1;
                continue;
            }
        };
        i += adv;
        tokens.push(Token {
            kind,
            span: Span::new(start, i),
        });
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span::new(len, len),
    });
    Lexed { tokens, diags, comments }
}
