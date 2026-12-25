//! What a number is made of, for bounds that ranges alone cannot see.
//!
//! In `x * (256 - t) + y * t` each product can be 256 times 255, but never both at once: where one weight is large,
//! the other is small. Ranges forget that both weights come from the same `t`. So a value is also kept as a sum of
//! products of the numbers it is made of (atoms), here `256*x - t*x + t*y`, with a range for each atom.
//!
//! Why the bounds of such a sum are right: no atom is in a product twice, so with all other atoms fixed the sum is
//! a straight line in each one. A straight line has its largest value at an end of the range. Moving one atom after
//! the other to its better end never makes the sum smaller, so the largest value is where every atom is at an end
//! of its range. The same holds for the smallest value. `bounds` looks at those corners.
//!
//! Two atoms that are equal stand for the same value. That is why an atom is either a number that is given out once
//! (for a name that is never written, or for the value that an expression had when it was computed) or the text of
//! an expression, and texts are only compared inside of one expression that calls nothing.

use std::cell::Cell;
use std::collections::BTreeMap;

use crate::ast::{Expr, ExprKind, TypeExpr};
use crate::num_ranges::{ArithOp, Range};

/// Larger sums, or sums that need more corners, are not worth the work.
const MOST_TERMS: usize = 24;
const MOST_CORNER_ATOMS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Atom {
    /// One value for all of its life: `(7, "")` for a name that is never written, `(7, ".w")` for a field of it.
    Fixed(u64, String),
    /// An expression that only reads, with its type.
    Text(String),
}

/// Gives out the numbers of `Atom::Fixed`, each one once.
pub fn fresh(next: &Cell<u64>) -> u64 {
    next.set(next.get() + 1);
    next.get()
}

/// A value as a sum of products of atoms.
#[derive(Debug, Clone, Default)]
pub struct Form {
    /// The atoms of a product, sorted and each at most once, with the factor before it. No atoms: the constant.
    terms: BTreeMap<Vec<Atom>, i128>,
    ranges: BTreeMap<Atom, Range>,
    /// Something in it may write, so a text before it and the same text after it can have two values.
    calls: bool,
}

impl Form {
    pub fn number(n: i128) -> Form {
        Form { terms: BTreeMap::from([(Vec::new(), n)]), ..Form::default() }
    }

    pub fn atom(a: Atom, range: Range) -> Form {
        Form { terms: BTreeMap::from([(vec![a.clone()], 1)]), ranges: BTreeMap::from([(a, range)]), calls: false }
    }

    /// The value of something that may write.
    pub fn of_call(next: &Cell<u64>, range: Range) -> Form {
        Form { calls: true, ..Form::atom(Atom::Fixed(fresh(next), String::new()), range) }
    }

    /// `a op b`, unless an atom would be in a product twice or the sum gets too large.
    pub fn of(op: ArithOp, a: Form, b: Form, next: &Cell<u64>) -> Option<Form> {
        let calls = a.calls || b.calls;
        let (a, b) = if calls { (a.settled(next), b.settled(next)) } else { (a, b) };
        let mut terms = BTreeMap::new();
        let mut add = |atoms: Vec<Atom>, factor: i128| {
            let f: &mut i128 = terms.entry(atoms).or_insert(0);
            *f = f.checked_add(factor)?;
            Some(())
        };
        if op == ArithOp::Mul {
            for (x, m) in &a.terms {
                for (y, n) in &b.terms {
                    if x.iter().any(|atom| y.contains(atom)) {
                        return None;
                    }
                    let mut both = [&x[..], &y[..]].concat();
                    both.sort();
                    add(both, m.checked_mul(*n)?)?;
                }
            }
        } else {
            for (x, m) in a.terms {
                add(x, m)?;
            }
            for (y, n) in b.terms {
                add(y, if op == ArithOp::Sub { n.checked_neg()? } else { n })?;
            }
        }
        terms.retain(|_, f| *f != 0);
        if terms.len() > MOST_TERMS {
            return None;
        }
        // Both sides have been computed when the result is used, so what each one says about an atom holds.
        let mut ranges = a.ranges;
        for (atom, r) in b.ranges {
            let known = ranges.entry(atom).or_insert(r);
            *known = known.clip(r);
        }
        ranges.retain(|atom, _| terms.keys().any(|t| t.contains(atom)));
        Some(Form { terms, ranges, calls })
    }

    pub fn ranges(&self) -> impl Iterator<Item = (&Atom, &Range)> {
        self.ranges.iter()
    }

    /// The smallest and the largest value for atoms in their ranges. `None` if that takes too many corners or
    /// too large numbers.
    pub fn bounds(&self) -> Option<Range> {
        // Atoms to put at their ends, until each product has at most one other atom. What is left is then a plain
        // sum of one line for each other atom, and the end that is better for each one is known from its factor.
        let mut ends: Vec<&Atom> = Vec::new();
        loop {
            let mut uses: BTreeMap<&Atom, usize> = BTreeMap::new();
            for t in self.terms.keys() {
                let others: Vec<&Atom> = t.iter().filter(|a| !ends.contains(a)).collect();
                if others.len() > 1 {
                    others.into_iter().for_each(|a| *uses.entry(a).or_insert(0) += 1);
                }
            }
            let Some((most, _)) = uses.into_iter().max_by_key(|(_, n)| *n) else { break };
            ends.push(most);
            if ends.len() > MOST_CORNER_ATOMS {
                return None;
            }
        }
        let mut all: Option<Range> = None;
        for corner in 0..1usize << ends.len() {
            let mut sum = 0i128;
            let mut lines: BTreeMap<&Atom, i128> = BTreeMap::new();
            for (t, factor) in &self.terms {
                let (mut f, mut other) = (*factor, None);
                for a in t {
                    match ends.iter().position(|e| *e == a) {
                        Some(k) => {
                            let r = self.ranges[a];
                            f = f.checked_mul(if corner >> k & 1 == 1 { r.hi } else { r.lo })?;
                        }
                        None => other = Some(a),
                    }
                }
                let to = other.map_or(&mut sum, |a| lines.entry(a).or_insert(0));
                *to = to.checked_add(f)?;
            }
            let mut here = Range { lo: sum, hi: sum };
            for (a, f) in lines {
                let r = self.ranges[a];
                let (x, y) = (f.checked_mul(r.lo)?, f.checked_mul(r.hi)?);
                here = Range { lo: here.lo.checked_add(x.min(y))?, hi: here.hi.checked_add(x.max(y))? };
            }
            all = Some(all.map_or(here, |r| r.join(here)));
        }
        all
    }

    /// The same value, of which is also known that it is in `r`: `256 - t` that is not below 0 says that `t` is at
    /// most 256.
    pub fn within(mut self, r: Range) -> Form {
        let constant = self.terms.get(&Vec::new()).copied().unwrap_or(0);
        let mut others = self.terms.iter().filter(|(t, _)| !t.is_empty());
        if let (Some((t, factor)), None) = (others.next(), others.next())
            && let ([atom], 1 | -1) = (&t[..], *factor)
        {
            let x = ArithOp::Sub.on(r, Range { lo: constant, hi: constant });
            let x = if *factor == 1 { x } else { x.negated() };
            self.ranges.entry(atom.clone()).and_modify(|known| *known = known.clip(x));
        }
        self
    }

    /// The value after it was computed, for other expressions: a text can have another value there.
    pub fn settled(self, next: &Cell<u64>) -> Form {
        let names: BTreeMap<Atom, Atom> = self
            .ranges
            .keys()
            .map(|a| match a {
                Atom::Fixed(..) => (a.clone(), a.clone()),
                Atom::Text(_) => (a.clone(), Atom::Fixed(fresh(next), String::new())),
            })
            .collect();
        let renamed = |t: Vec<Atom>| {
            let mut t: Vec<Atom> = t.iter().map(|a| names[a].clone()).collect();
            t.sort();
            t
        };
        Form {
            terms: self.terms.into_iter().map(|(t, f)| (renamed(t), f)).collect(),
            ranges: self.ranges.into_iter().map(|(a, r)| (names[&a].clone(), r)).collect(),
            calls: false,
        }
    }
}

/// The text of an expression that only reads.
pub fn text_of(e: &Expr) -> Option<String> {
    Some(match &e.kind {
        ExprKind::Int(n) => n.to_string(),
        ExprKind::Ident(n) => n.clone(),
        ExprKind::Field(b, f) => format!("{}.{}", text_of(b)?, f),
        ExprKind::Index(b, i) => format!("{}[{}]", text_of(b)?, text_of(i)?),
        ExprKind::Cast(x, TypeExpr::Named(t, args)) if args.is_empty() => format!("({} as {})", text_of(x)?, t),
        ExprKind::Unary(op, x) => format!("({:?} {})", op, text_of(x)?),
        ExprKind::Binary(op, l, r) => format!("({:?} {} {})", op, text_of(l)?, text_of(r)?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The checks left in the release code of `fn f(head) ret { body }`.
    fn checks(head: &str, body: &str) -> usize {
        let source = format!("const ONE: u32 = 256;\nstruct Mix {{ t: u32 }}\nfn next(mut n: u32) u32 {{ n = (n + 1) & 255; ret n; }}\npub fn f({head} {{ {body} }}");
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, true);
        let code = rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program");
        let code = &code[code.find("fn f(").expect("the function")..];
        ["__smp_add(", "__smp_sub(", "__smp_mul("].iter().map(|f| code.matches(f).count()).sum()
    }

    /// Every sum of products of up to four atoms with small factors, against all values that the atoms can have.
    #[test]
    fn bounds_are_the_smallest_and_the_largest_value() {
        let mut state = 1u64;
        let mut pick = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let mut known = 0;
        for _ in 0..3000 {
            let next = Cell::new(0);
            let atoms: Vec<(Atom, Range)> = (0..4)
                .map(|_| {
                    let lo = pick(9) as i128 - 5;
                    (Atom::Fixed(fresh(&next), String::new()), Range { lo, hi: lo + pick(4) as i128 })
                })
                .collect();
            let mut terms: Vec<(usize, i128)> = Vec::new();
            for which in 0..16usize {
                if pick(3) == 0 {
                    terms.push((which, pick(11) as i128 - 5));
                }
            }
            let mut sum = Form::number(0);
            for (which, factor) in &terms {
                let of = atoms.iter().enumerate().filter(|(k, _)| which >> k & 1 == 1);
                let product = of.fold(Form::number(*factor), |p, (_, (a, r))| {
                    Form::of(ArithOp::Mul, p, Form::atom(a.clone(), *r), &next).expect("each atom once")
                });
                sum = Form::of(ArithOp::Add, sum, product, &next).expect("a short sum");
            }
            let mut all: Option<Range> = None;
            let mut at: Vec<i128> = atoms.iter().map(|(_, r)| r.lo).collect();
            'values: loop {
                let v = terms.iter().map(|(which, f)| (0..4).filter(|k| which >> k & 1 == 1).fold(*f, |p, k| p * at[k])).sum();
                let here = Range { lo: v, hi: v };
                all = Some(all.map_or(here, |r| r.join(here)));
                for k in 0..4 {
                    if at[k] < atoms[k].1.hi {
                        at[k] += 1;
                        continue 'values;
                    }
                    at[k] = atoms[k].1.lo;
                }
                break;
            }
            if let Some(found) = sum.bounds() {
                known += 1;
                assert_eq!(Some(found), all, "{terms:?} {atoms:?}");
            }
        }
        assert_eq!(known, 3000, "four atoms never need too many corners");
    }

    #[test]
    fn a_weight_and_its_rest_are_never_large_at_once() {
        const TWO: &str = "x: u8, y: u8, t: u16) u16 req t <= 256";
        for (head, body, left) in [
            // In any order, up to the last number that fits.
            (TWO, "ret (x as u16) * (256 - t) + t * (y as u16) + 255;", 0),
            (TWO, "ret (x as u16) * (256 - t) + t * (y as u16) + 256;", 1),
            (TWO, "ret 255 + t * (y as u16) + (256 - t) * (x as u16);", 0),
            (TWO, "let rest = 256 - t; ret rest * (x as u16) + (y as u16) * t;", 0),
            (TWO, "ret (x as u16) * (ONE as u16 - t) + t * (y as u16);", 0),
            ("x: u8, y: u8, t: u16) u16 req t <= 257", "ret (x as u16) * (257 - t) + t * (y as u16);", 0),
            ("x: u8, y: u8, t: u16) u16 req t <= 258", "ret (x as u16) * (258 - t) + t * (y as u16);", 3),
            ("x: u8, y: u8, t: u8) u16", "let a = x as u16; ret a * 255 - a * (t as u16) + (y as u16) * (t as u16);", 0),
            ("x: u16, y: u16, t: u32) u32 req t <= 65536", "ret (x as u32) * (65536 - t) + (y as u32) * t + 65535;", 0),
            ("x: u16, y: u16, t: u32) u32 req t <= 65536", "ret (x as u32) * (65536 - t) + (y as u32) * t + 65536;", 1),
            ("x: u8, y: u8, k: []u8, i: usize) u16", "ret (x as u16) * (255 - k[i] as u16) + (y as u16) * (k[i] as u16);", 0),
            ("x: u8, y: u8, m: Mix) u16 req m.t <= 256", "let rest = 256 - m.t as u16; ret (x as u16) * rest + (y as u16) * (m.t as u16);", 0),
            // Two weights at once.
            (
                "a: u8, b: u8, c: u8, d: u8, u: u16, v: u16) u16 req u <= 16 req v <= 16",
                "ret (a as u16) * (16 - u) * (16 - v) + (b as u16) * u * (16 - v) + (c as u16) * (16 - u) * v + (d as u16) * u * v + 255;",
                0,
            ),
            // Two weights that have nothing to do with each other.
            ("x: u8, y: u8, s: u16, t: u16) u16 req s <= 256 req t <= 256", "ret (x as u16) * (256 - s) + t * (y as u16);", 1),
            // `256 - t` stops the program if `t` is more than 256.
            ("x: u8, y: u8, t: u32) u32", "let rest = 256 - t; ret (x as u32) * rest + (y as u32) * t;", 1),
            ("x: u8, y: u8, t: u32) u32", "ret (x as u32) * (256 - t) + (y as u32) * t;", 2),
            // A name that is written in between, or that another variable has taken.
            (TWO, "let mut s = t; let rest = 256 - s; s = 256; ret (x as u16) * rest + (y as u16) * s;", 3),
            ("x: u8, y: u8, t: u16, s: u16) u16 req t <= 256 req s <= 256", "let rest = 256 - t; let t = s; ret (x as u16) * rest + (y as u16) * t;", 1),
            // The same text, without and with a call that writes in between.
            ("p: u32) u32", "let mut n = p; ret (n & 255) * 16777216 + (255 - (n & 255)) * 16777216;", 0),
            ("p: u32) u32", "let mut n = p; ret (n & 255) * 16777216 + (next(mut n) & 0) + (255 - (n & 255)) * 16777216;", 1),
            // What wraps is known where it does not have to.
            ("x: u8) u32", "ret (x as u32).wrapping_mul(16843008) + 255;", 0),
            ("x: u8) u32", "ret (x as u32).wrapping_mul(16843010) + 1;", 1),
            ("x: i8) i32", "ret ((x as i32) << 24) - 0;", 0),
            ("x: i8) i32", "ret ((x as i32) << 25) - 1;", 1),
        ] {
            assert_eq!(checks(head, body), left, "{head} {body}");
        }
    }
}
