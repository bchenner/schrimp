use std::fmt;

use crate::sources::{SourceFile, Sources};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
    pub fn moved(self, by: usize) -> Span {
        Span::new(self.start + by, self.end + by)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
}

impl Applicability {
    pub fn as_str(self) -> &'static str {
        match self {
            Applicability::MachineApplicable => "MachineApplicable",
            Applicability::MaybeIncorrect => "MaybeIncorrect",
            Applicability::HasPlaceholders => "HasPlaceholders",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextEdit {
    pub span: Span,
    pub replacement: String,
}

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub message: String,
    pub applicability: Applicability,
    pub edits: Vec<TextEdit>,
}

#[derive(Debug, Clone)]
pub struct SecondarySpan {
    pub span: Span,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub label: String,
    pub secondary: Vec<SecondarySpan>,
    pub suggestions: Vec<Suggestion>,
}

impl Diagnostic {
    pub fn error(code: &str, message: impl Into<String>, span: Span, label: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            severity: Severity::Error,
            message: message.into(),
            span,
            label: label.into(),
            secondary: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    pub fn warning(code: &str, message: impl Into<String>, span: Span, label: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            severity: Severity::Warning,
            message: message.into(),
            span,
            label: label.into(),
            secondary: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    pub fn with_secondary(mut self, span: Span, label: impl Into<String>) -> Self {
        self.secondary.push(SecondarySpan {
            span,
            label: label.into(),
        });
        self
    }

    pub fn with_suggestion(
        mut self,
        message: impl Into<String>,
        applicability: Applicability,
        span: Span,
        replacement: impl Into<String>,
    ) -> Self {
        self.suggestions.push(Suggestion {
            message: message.into(),
            applicability,
            edits: vec![TextEdit {
                span,
                replacement: replacement.into(),
            }],
        });
        self
    }

    /// Every place in the report, `by` bytes later.
    pub fn move_by(&mut self, by: usize) {
        let edits = self.suggestions.iter_mut().flat_map(|s| &mut s.edits).map(|e| &mut e.span);
        let places = self.secondary.iter_mut().map(|s| &mut s.span).chain(edits);
        places.chain([&mut self.span]).for_each(|s| *s = s.moved(by));
    }

    /// Places are offsets in the file they are in. That is `file`, unless a place has a `file` of its own.
    pub fn to_json(&self, files: &Sources) -> String {
        let (file, span) = files.local(self.span);
        let (line, col) = byte_to_line_col(&file.text, span.start);
        let other = |f: &SourceFile| if f.path == file.path { String::new() } else { format!("\"file\":{},", json_str(&f.path)) };
        let shown = |s: &str| json_str(&files.show(s));
        let mut out = String::new();
        out.push('{');
        out.push_str(&format!(
            "\"code\":{},\"severity\":{},\"message\":{},\"file\":{},\"line\":{},\"col\":{},\"primary_span\":{{\"byte_start\":{},\"byte_end\":{},\"label\":{}}}",
            json_str(&self.code),
            json_str(self.severity.as_str()),
            shown(&self.message),
            json_str(&file.path),
            line,
            col,
            span.start,
            span.end,
            shown(&self.label)
        ));
        out.push_str(",\"secondary_spans\":[");
        for (i, sec) in self.secondary.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let (f, at) = files.local(sec.span);
            let (sl, sc) = byte_to_line_col(&f.text, at.start);
            out.push_str(&format!(
                "{{{}\"byte_start\":{},\"byte_end\":{},\"line\":{},\"col\":{},\"label\":{}}}",
                other(f),
                at.start,
                at.end,
                sl,
                sc,
                shown(&sec.label)
            ));
        }
        out.push_str("],\"suggestions\":[");
        for (i, sug) in self.suggestions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"message\":{},\"applicability\":{},\"edits\":[",
                shown(&sug.message),
                json_str(sug.applicability.as_str())
            ));
            for (j, ed) in sug.edits.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let (f, at) = files.local(ed.span);
                out.push_str(&format!(
                    "{{{}\"byte_start\":{},\"byte_end\":{},\"replacement\":{}}}",
                    other(f),
                    at.start,
                    at.end,
                    json_str(&files.plain(&ed.replacement))
                ));
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }

    pub fn to_human(&self, files: &Sources) -> String {
        let (file, span) = files.local(self.span);
        let (line, col) = byte_to_line_col(&file.text, span.start);
        let mut out = format!(
            "{}[{}]: {}\n  --> {}:{}:{}\n",
            self.severity.as_str(),
            self.code,
            files.show(&self.message),
            file.path,
            line,
            col
        );
        if !self.label.is_empty() {
            out.push_str(&format!("   | note: {}\n", files.show(&self.label)));
        }
        for sec in &self.secondary {
            let (f, at) = files.local(sec.span);
            let (sl, sc) = byte_to_line_col(&f.text, at.start);
            let other = if f.path == file.path { String::new() } else { format!("{}:", f.path) };
            out.push_str(&format!("   | also ({}{}:{}): {}\n", other, sl, sc, files.show(&sec.label)));
        }
        for sug in &self.suggestions {
            out.push_str(&format!("   | help [{}]: {}\n", sug.applicability.as_str(), files.show(&sug.message)));
        }
        out
    }
}

pub fn byte_to_line_col(src: &str, byte_idx: usize) -> (usize, usize) {
    let clamped = byte_idx.min(src.len());
    let mut line = 1usize;
    let mut col = 1usize;
    for (idx, ch) in src.char_indices() {
        if idx >= clamped {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}
