//! Which values the arms of a `match` leave out, and which arms can never run.
//!
//! A variant holds one value and there are no tuples, so a pattern is a list of ways: `Some(Err(1 | 2))` goes through
//! `Some` and `Err` to the number 1, or to the number 2. The values of a type are a tree of variants with numbers,
//! texts and so on at its leaves, and one way covers a whole branch of it, or some numbers of a leaf.

use crate::ast::{Pattern, PatternKind};
use crate::fmt::{FmtMode, pattern_text};
use crate::span::Span;

/// The values of a type, as far as patterns tell them apart.
pub enum Values<T> {
    /// The whole numbers from one to the other.
    Numbers(i128, i128),
    /// These numbers, and it is not known what else.
    AtLeast(i128, i128),
    /// `Shape::` or nothing, and the variants with what they hold.
    Variants(String, Vec<(String, Option<T>)>),
    /// Texts, floats and all else that only a name or `_` covers.
    Open,
}

#[derive(Debug, Clone, PartialEq)]
enum End {
    All,
    Numbers(i128, i128),
    /// A text, or a constant whose value is not known.
    One(String),
}

#[derive(Debug, Clone)]
pub struct Way {
    through: Vec<String>,
    end: End,
    pub span: Span,
}

/// What is left of a way below some variants.
type Rest<'a> = (&'a [String], &'a End);

/// The ways through a pattern. `constant` knows the constants, with the value as a pattern where it has one.
pub fn ways(p: &Pattern, constant: &dyn Fn(&str) -> Option<Option<PatternKind>>) -> Vec<Way> {
    let end = |end| vec![Way { through: Vec::new(), end, span: p.span }];
    let (name, below) = match &p.kind {
        PatternKind::Wildcard => return end(End::All),
        PatternKind::Str(_) => return end(End::One(pattern_text(p, FmtMode::Human))),
        PatternKind::Int(_) | PatternKind::Byte(_) | PatternKind::Range { .. } => {
            let (from, to) = p.numbers().unwrap_or_default();
            return end(End::Numbers(from.unwrap_or(i128::MIN), to.unwrap_or(i128::MAX)));
        }
        PatternKind::Any(all) => return all.iter().flat_map(|q| ways(q, constant)).collect(),
        PatternKind::Name(n) if n != "None" => {
            return match constant(n) {
                None => end(End::All),
                Some(None) => end(End::One(n.clone())),
                Some(Some(kind)) => ways(&Pattern { kind, span: p.span }, constant),
            };
        }
        PatternKind::Name(n) => (n.clone(), end(End::All)),
        PatternKind::Bool(b) => (b.to_string(), end(End::All)),
        PatternKind::Variant { variant, of, .. } => (variant.clone(), of.as_ref().map_or_else(|| end(End::All), |q| ways(q, constant))),
    };
    let through = |w: Way| Way { through: [vec![name.clone()], w.through].concat(), ..w };
    below.into_iter().map(through).collect()
}

/// Patterns for exactly the values that no way covers.
pub fn left_out<T>(ty: &T, ways: &[Way], of: &dyn Fn(&T) -> Values<T>) -> Vec<String> {
    missing(ty, &rests(ways), of, &mut false)
}

/// Whether the way covers a value that those before it leave out. Also true if that is not known.
pub fn adds<T>(ty: &T, before: &[Way], way: &Way, of: &dyn Fn(&T) -> Values<T>) -> bool {
    is_new(ty, &rests(before), (&way.through, &way.end), of)
}

fn rests(ways: &[Way]) -> Vec<Rest<'_>> {
    ways.iter().map(|w| (&w.through[..], &w.end)).collect()
}

fn ends<'a>(ways: &[Rest<'a>]) -> impl Iterator<Item = &'a End> {
    ways.iter().filter(|(through, _)| through.is_empty()).map(|(_, end)| *end)
}

fn below<'a>(ways: &[Rest<'a>], name: &str) -> Vec<Rest<'a>> {
    ways.iter().filter_map(|(through, end)| through.split_first().filter(|(n, _)| *n == name).map(|(_, rest)| (rest, *end))).collect()
}

/// A constant without a known value may be any of them.
fn known<T>(values: Values<T>, ways: &[Rest]) -> Values<T> {
    match values {
        Values::Open => values,
        _ if ends(ways).any(|e| matches!(e, End::One(_))) => Values::AtLeast(1, 0),
        _ => values,
    }
}

fn missing<T>(ty: &T, ways: &[Rest], of: &dyn Fn(&T) -> Values<T>, unsure: &mut bool) -> Vec<String> {
    if ends(ways).any(|e| *e == End::All) {
        return Vec::new();
    }
    let values = known(of(ty), ways);
    *unsure |= matches!(values, Values::AtLeast(..));
    match values {
        Values::Open => vec!["_".to_string()],
        Values::Numbers(lo, hi) | Values::AtLeast(lo, hi) => {
            let text = |(a, b): (i128, i128)| match (a == lo, b == hi) {
                // The largest `usize` has no number of its own.
                _ if a == b && b != hi => a.to_string(),
                (true, true) => "_".to_string(),
                (true, false) => format!("..={}", b),
                (false, true) => format!("{}..", a),
                (false, false) => format!("{}..={}", a, b),
            };
            gaps(lo, hi, ways).into_iter().map(text).collect()
        }
        Values::Variants(path, all) => {
            let mut out = Vec::new();
            for (name, held) in &all {
                let ways = below(ways, name);
                match held {
                    Some(_) if ways.is_empty() => out.push(format!("{}{}(_)", path, name)),
                    Some(t) => out.extend(missing(t, &ways, of, unsure).iter().map(|m| format!("{}{}({})", path, name, m))),
                    None if ways.is_empty() => out.push(format!("{}{}", path, name)),
                    None => {}
                }
            }
            out
        }
    }
}

fn is_new<T>(ty: &T, before: &[Rest], (through, end): Rest, of: &dyn Fn(&T) -> Values<T>) -> bool {
    if ends(before).any(|e| *e == End::All) {
        return false;
    }
    let values = known(of(ty), before);
    if let Some((name, rest)) = through.split_first() {
        let Values::Variants(_, all) = &values else { return true };
        let before = below(before, name);
        return match all.iter().find(|(n, _)| n == name) {
            Some((_, Some(t))) => is_new(t, &before, (rest, end), of),
            _ => before.is_empty(),
        };
    }
    match (end, values) {
        (End::All, _) => {
            let mut unsure = false;
            !missing(ty, before, of, &mut unsure).is_empty() || unsure
        }
        (End::Numbers(a, b), Values::Numbers(lo, hi)) => !gaps(lo.max(*a), hi.min(*b), before).is_empty(),
        (End::Numbers(a, b), _) => !gaps(*a, *b, before).is_empty(),
        (End::One(_), _) => !ends(before).any(|e| e == end),
    }
}

/// The numbers from `lo` to `hi` that no way covers.
fn gaps(lo: i128, hi: i128, ways: &[Rest]) -> Vec<(i128, i128)> {
    let mut taken: Vec<(i128, i128)> = ends(ways).filter_map(|e| if let End::Numbers(a, b) = e { Some((*a, *b)) } else { None }).collect();
    taken.sort_unstable();
    let mut out = Vec::new();
    let mut next = lo;
    for (a, b) in taken {
        if a > next && next <= hi {
            out.push((next, hi.min(a - 1)));
        }
        next = next.max(b.saturating_add(1));
    }
    if next <= hi {
        out.push((next, hi));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{ExprKind, Item};
    use crate::lexer::lex;
    use crate::parser::Parser;

    /// Small types, of which every value can be tried.
    #[derive(Debug, Clone)]
    enum Is {
        Numbers(i128, i128),
        Bool,
        /// `"a"`, `"b"`, and `"other"` for all other texts, which no pattern names.
        Text,
        Option(Box<Is>),
        Result(Box<Is>, Box<Is>),
        /// `S::Dot`, `S::Of(..)`
        Shape(Box<Is>),
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Value {
        Number(i128),
        Text(&'static str),
        In(&'static str, Option<Box<Value>>),
    }

    impl Is {
        fn variants(&self) -> Vec<(&'static str, Option<Is>)> {
            match self {
                Is::Bool => vec![("true", None), ("false", None)],
                Is::Option(t) => vec![("Some", Some((**t).clone())), ("None", None)],
                Is::Result(t, e) => vec![("Ok", Some((**t).clone())), ("Err", Some((**e).clone()))],
                Is::Shape(t) => vec![("Dot", None), ("Of", Some((**t).clone()))],
                Is::Numbers(..) | Is::Text => Vec::new(),
            }
        }

        fn path(&self) -> &'static str {
            if let Is::Shape(_) = self { "S::" } else { "" }
        }

        fn values(&self) -> Vec<Value> {
            match self {
                Is::Numbers(lo, hi) => (*lo..=*hi).map(Value::Number).collect(),
                Is::Text => ["a", "b", "other"].map(Value::Text).to_vec(),
                _ => {
                    let held = |(name, t): (&'static str, Option<Is>)| match t {
                        Some(t) => t.values().into_iter().map(|v| Value::In(name, Some(Box::new(v)))).collect(),
                        None => vec![Value::In(name, None)],
                    };
                    self.variants().into_iter().flat_map(held).collect()
                }
            }
        }
    }

    fn of(t: &Is) -> Values<Is> {
        match t {
            Is::Numbers(lo, hi) => Values::Numbers(*lo, *hi),
            Is::Text => Values::Open,
            _ => Values::Variants(t.path().to_string(), t.variants().into_iter().map(|(n, t)| (n.to_string(), t)).collect()),
        }
    }

    fn fits(p: &Pattern, v: &Value) -> bool {
        match (&p.kind, v) {
            (PatternKind::Wildcard, _) => true,
            (PatternKind::Any(all), _) => all.iter().any(|q| fits(q, v)),
            (PatternKind::Name(n), Value::In(m, None)) if n == "None" => n == m,
            (PatternKind::Name(n), _) => n != "None",
            (PatternKind::Bool(b), Value::In(m, _)) => b.to_string() == *m,
            (PatternKind::Str(s), Value::Text(t)) => s == t,
            (PatternKind::Variant { variant, of, .. }, Value::In(m, held)) => {
                variant == m && of.as_ref().zip(held.as_ref()).is_none_or(|(q, v)| fits(q, v))
            }
            (_, Value::Number(v)) => p.numbers().is_some_and(|(a, b)| a.is_none_or(|a| a <= *v) && b.is_none_or(|b| *v <= b)),
            _ => false,
        }
    }

    fn pattern(text: &str) -> Pattern {
        let mut parser = Parser::new(lex(&format!("fn f() {{ match x {{ {} => 0 }} }}", text)).0);
        let prog = parser.parse_program();
        assert!(parser.diags.is_empty(), "{}", text);
        let Item::Fn(f) = &prog.items[0] else { panic!("{}", text) };
        let ExprKind::Match { arms, .. } = &f.body.tail.as_ref().unwrap().kind else { panic!("{}", text) };
        arms[0].pattern.clone()
    }

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }

        fn ty(&mut self, depth: usize) -> Is {
            match self.below(if depth == 0 { 4 } else { 8 }) {
                0 => Is::Bool,
                1 => Is::Text,
                2 | 3 => {
                    let lo = self.below(4) as i128 - 2;
                    Is::Numbers(lo, lo + self.below(5) as i128)
                }
                4 | 5 => Is::Option(Box::new(self.ty(depth - 1))),
                6 => Is::Result(Box::new(self.ty(depth - 1)), Box::new(self.ty(depth - 1))),
                _ => Is::Shape(Box::new(self.ty(depth - 1))),
            }
        }

        fn pattern(&mut self, t: &Is) -> String {
            match self.below(9) {
                0 => return "_".to_string(),
                1 => return "x".to_string(),
                2 | 3 => return format!("{} | {}", self.pattern(t), self.pattern(t)),
                _ => {}
            }
            match t {
                Is::Numbers(lo, hi) => {
                    let a = lo + self.below((hi - lo + 1) as usize) as i128;
                    let b = a + self.below((hi - a + 1) as usize) as i128;
                    match self.below(6) {
                        0 => format!("{}..={}", a, b),
                        1 => format!("{}..{}", a, b + 1),
                        2 => format!("{}..", a),
                        3 => format!("..={}", b),
                        4 => format!("..{}", b + 1),
                        _ => a.to_string(),
                    }
                }
                Is::Text => ["\"a\"", "\"b\""][self.below(2)].to_string(),
                _ => {
                    let all = t.variants();
                    let (name, held) = &all[self.below(all.len())];
                    let held = held.as_ref().map(|t| format!("({})", self.pattern(t))).unwrap_or_default();
                    format!("{}{}{}", t.path(), name, held)
                }
            }
        }
    }

    #[test]
    fn it_agrees_with_trying_every_value() {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let (mut whole, mut idle) = (0, 0);
        for _ in 0..20_000 {
            let ty = dice.ty(3);
            let mut left = ty.values();
            let mut taken: Vec<Way> = Vec::new();
            let mut arms = Vec::new();
            for _ in 0..1 + dice.below(6) {
                arms.push(dice.pattern(&ty));
                let p = pattern(&arms[arms.len() - 1]);
                for w in ways(&p, &|_| None) {
                    // The text of the way itself: one of the alternatives that `|` spreads out.
                    let fits_way = |v: &Value| {
                        let mut v = v;
                        let mut t = &w.through[..];
                        while let ([name, rest @ ..], Value::In(m, held)) = (t, v) {
                            match held {
                                _ if name != m => return false,
                                Some(held) => {
                                    v = held;
                                    t = rest;
                                }
                                None => return true,
                            }
                        }
                        match (&w.end, v) {
                            (End::All, _) => true,
                            (End::Numbers(a, b), Value::Number(n)) => a <= n && n <= b,
                            (End::One(s), Value::Text(t)) => *s == format!("\"{}\"", t),
                            _ => false,
                        }
                    };
                    let new = left.iter().any(fits_way);
                    assert_eq!(adds(&ty, &taken, &w, &of), new, "{:?} in {:?} of {:?}", w, arms, ty);
                    idle += usize::from(!new);
                    left.retain(|v| !fits_way(v));
                    taken.push(w);
                }
                assert!(left.iter().all(|v| !fits(&p, v)), "{:?} of {:?}", arms, ty);
            }
            let missing: Vec<Pattern> = left_out(&ty, &taken, &of).iter().map(|t| pattern(t)).collect();
            for v in ty.values() {
                // `_` stands for the texts that are left over.
                let named = missing.iter().any(|p| fits(p, &v));
                let is_left = left.contains(&v);
                assert!(named == is_left || named && format!("{:?}", v).contains("Text"), "{:?} in {:?} of {:?}", v, arms, ty);
            }
            whole += usize::from(left.is_empty());
        }
        assert!(whole > 2_000 && idle > 2_000, "{} were complete, {} ways never ran", whole, idle);
    }

    #[test]
    fn what_is_not_known_is_not_reported() {
        let unsure = |t: &Is| match t {
            Is::Numbers(..) => Values::AtLeast(0, 127),
            t => of(t),
        };
        let ty = Is::Option(Box::new(Is::Numbers(0, 0)));
        let constant = |n: &str| (n == "N").then_some(None);
        let all = |texts: &[&str]| -> Vec<Way> { texts.iter().flat_map(|t| ways(&pattern(t), &constant)).collect() };
        assert_eq!(left_out(&ty, &all(&["Some(0..=99)", "None"]), &unsure), ["Some(100..)"]);
        assert!(left_out(&ty, &all(&["Some(0..=127)", "None"]), &unsure).is_empty());
        assert!(adds(&ty, &all(&["Some(0..=127)", "None"]), &all(&["_"])[0], &unsure));
        assert!(!adds(&ty, &all(&["Some(0..=127)", "None"]), &all(&["Some(3..5)"])[0], &unsure));
        let number = Is::Numbers(0, 9);
        assert!(left_out(&number, &all(&["0..=5", "N"]), &of).is_empty());
        assert!(adds(&number, &all(&["0..=5", "N"]), &all(&["_"])[0], &of));
        assert!(!adds(&number, &all(&["0..=5", "N"]), &all(&["N"])[0], &of));
    }
}
