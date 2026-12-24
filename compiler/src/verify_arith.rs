//! Zero-dependency exact integer/rational arithmetic, interval propagator,
//! and Dutertre–de Moura incremental sparse Simplex (LIA) with Bland's rule,
//! Farkas unsat-core extraction, GCD test, and bounded integer branch-and-bound.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;

// ============================================================================
// 1. Exact Arbitrary-Precision Integer (i128 stack fast-path + BigInt fallback)
// ============================================================================

#[derive(Clone, Eq, Hash)]
pub enum ExactInt {
    Small(i128),
    /// Sign-magnitude base-2^32 limbs (little-endian), normalized (no trailing 0s, never -0).
    Big { neg: bool, limbs: Vec<u32> },
}

impl ExactInt {
    pub const ZERO: ExactInt = ExactInt::Small(0);
    pub const ONE: ExactInt = ExactInt::Small(1);

    #[inline]
    pub fn from_i64(v: i64) -> Self {
        ExactInt::Small(v as i128)
    }

    #[inline]
    pub fn from_i128(v: i128) -> Self {
        ExactInt::Small(v)
    }

    #[inline]
    pub fn from_u128(v: u128) -> Self {
        if v <= i128::MAX as u128 {
            ExactInt::Small(v as i128)
        } else {
            Self::from_sign_u128(false, v)
        }
    }

    fn from_sign_u128(neg: bool, mag: u128) -> Self {
        if mag == 0 {
            return ExactInt::Small(0);
        }
        if !neg && mag <= i128::MAX as u128 {
            return ExactInt::Small(mag as i128);
        }
        if neg && mag <= (i128::MAX as u128) + 1 {
            if mag == (i128::MAX as u128) + 1 {
                return ExactInt::Small(i128::MIN);
            }
            return ExactInt::Small(-(mag as i128));
        }
        let mut limbs = Vec::with_capacity(4);
        let mut x = mag;
        while x > 0 {
            limbs.push((x & 0xFFFF_FFFF) as u32);
            x >>= 32;
        }
        Self::normalize(neg, limbs)
    }

    fn normalize(neg: bool, mut limbs: Vec<u32>) -> Self {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        if limbs.is_empty() {
            return ExactInt::Small(0);
        }
        if limbs.len() <= 4 {
            let mut mag = 0u128;
            for (i, &w) in limbs.iter().enumerate() {
                mag |= (w as u128) << (i * 32);
            }
            if !neg && mag <= i128::MAX as u128 {
                return ExactInt::Small(mag as i128);
            }
            if neg && mag <= (i128::MAX as u128) + 1 {
                if mag == (i128::MAX as u128) + 1 {
                    return ExactInt::Small(i128::MIN);
                }
                return ExactInt::Small(-(mag as i128));
            }
        }
        ExactInt::Big { neg, limbs }
    }

    fn to_sign_limbs(&self) -> (bool, Vec<u32>) {
        match self {
            ExactInt::Small(v) => {
                if *v == 0 {
                    (false, Vec::new())
                } else {
                    let neg = *v < 0;
                    let mut mag = v.unsigned_abs();
                    let mut limbs = Vec::with_capacity(4);
                    while mag > 0 {
                        limbs.push((mag & 0xFFFF_FFFF) as u32);
                        mag >>= 32;
                    }
                    (neg, limbs)
                }
            }
            ExactInt::Big { neg, limbs } => (*neg, limbs.clone()),
        }
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        matches!(self, ExactInt::Small(0))
    }

    #[inline]
    pub fn is_one(&self) -> bool {
        matches!(self, ExactInt::Small(1))
    }

    #[inline]
    pub fn is_neg(&self) -> bool {
        match self {
            ExactInt::Small(v) => *v < 0,
            ExactInt::Big { neg, .. } => *neg,
        }
    }

    #[inline]
    pub fn is_pos(&self) -> bool {
        !self.is_zero() && !self.is_neg()
    }

    pub fn to_i128(&self) -> Option<i128> {
        match self {
            ExactInt::Small(v) => Some(*v),
            ExactInt::Big { .. } => None,
        }
    }

    pub fn neg(&self) -> Self {
        match self {
            ExactInt::Small(v) => match v.checked_neg() {
                Some(n) => ExactInt::Small(n),
                None => Self::from_sign_u128(false, v.unsigned_abs()),
            },
            ExactInt::Big { neg, limbs } => Self::normalize(!*neg, limbs.clone()),
        }
    }

    pub fn abs(&self) -> Self {
        if self.is_neg() {
            self.neg()
        } else {
            self.clone()
        }
    }

    fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
        if a.len() != b.len() {
            return a.len().cmp(&b.len());
        }
        for i in (0..a.len()).rev() {
            if a[i] != b[i] {
                return a[i].cmp(&b[i]);
            }
        }
        Ordering::Equal
    }

    fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let n = a.len().max(b.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        for i in 0..n {
            let av = *a.get(i).unwrap_or(&0) as u64;
            let bv = *b.get(i).unwrap_or(&0) as u64;
            let sum = av + bv + carry;
            out.push((sum & 0xFFFF_FFFF) as u32);
            carry = sum >> 32;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        out
    }

    /// Requires a >= b.
    fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(a.len());
        let mut borrow = 0i64;
        for i in 0..a.len() {
            let av = a[i] as i64;
            let bv = *b.get(i).unwrap_or(&0) as i64;
            let mut diff = av - bv - borrow;
            if diff < 0 {
                diff += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(diff as u32);
        }
        out
    }

    fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        if a.is_empty() || b.is_empty() {
            return Vec::new();
        }
        let mut out = vec![0u32; a.len() + b.len()];
        for (i, &av) in a.iter().enumerate() {
            let mut carry = 0u64;
            let av64 = av as u64;
            for (j, &bv) in b.iter().enumerate() {
                let prod = av64 * (bv as u64) + (out[i + j] as u64) + carry;
                out[i + j] = (prod & 0xFFFF_FFFF) as u32;
                carry = prod >> 32;
            }
            if carry > 0 {
                out[i + b.len()] = out[i + b.len()].wrapping_add(carry as u32);
            }
        }
        out
    }

    /// Binary long division on non-empty unsigned limb vectors: returns (quot, rem).
    fn div_rem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
        assert!(!b.is_empty(), "division by zero in ExactInt");
        match Self::cmp_mag(a, b) {
            Ordering::Less => return (Vec::new(), a.to_vec()),
            Ordering::Equal => return (vec![1], Vec::new()),
            Ordering::Greater => {}
        }
        let mut q = vec![0u32; a.len()];
        let mut r: Vec<u32> = Vec::new();
        let total_bits = a.len() * 32;
        for bit_idx in (0..total_bits).rev() {
            // r <<= 1
            let mut carry = ((a[bit_idx / 32] >> (bit_idx % 32)) & 1) as u64;
            for w in &mut r {
                let v = ((*w as u64) << 1) | carry;
                *w = (v & 0xFFFF_FFFF) as u32;
                carry = v >> 32;
            }
            if carry > 0 {
                r.push(carry as u32);
            }
            while r.last() == Some(&0) {
                r.pop();
            }
            if Self::cmp_mag(&r, b) != Ordering::Less {
                r = Self::sub_mag(&r, b);
                while r.last() == Some(&0) {
                    r.pop();
                }
                q[bit_idx / 32] |= 1u32 << (bit_idx % 32);
            }
        }
        while q.last() == Some(&0) {
            q.pop();
        }
        (q, r)
    }

    pub fn add(&self, o: &Self) -> Self {
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, o) {
            if let Some(s) = a.checked_add(*b) {
                return ExactInt::Small(s);
            }
        }
        let (an, al) = self.to_sign_limbs();
        let (bn, bl) = o.to_sign_limbs();
        if an == bn {
            Self::normalize(an, Self::add_mag(&al, &bl))
        } else {
            match Self::cmp_mag(&al, &bl) {
                Ordering::Equal => ExactInt::Small(0),
                Ordering::Greater => Self::normalize(an, Self::sub_mag(&al, &bl)),
                Ordering::Less => Self::normalize(bn, Self::sub_mag(&bl, &al)),
            }
        }
    }

    pub fn sub(&self, o: &Self) -> Self {
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, o) {
            if let Some(d) = a.checked_sub(*b) {
                return ExactInt::Small(d);
            }
        }
        self.add(&o.neg())
    }

    pub fn mul(&self, o: &Self) -> Self {
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, o) {
            if let Some(p) = a.checked_mul(*b) {
                return ExactInt::Small(p);
            }
        }
        let (an, al) = self.to_sign_limbs();
        let (bn, bl) = o.to_sign_limbs();
        Self::normalize(an ^ bn, Self::mul_mag(&al, &bl))
    }

    /// Truncating division & remainder toward zero (matching Rust / Schrimp `/` and `%`).
    pub fn div_rem_trunc(&self, o: &Self) -> (Self, Self) {
        assert!(!o.is_zero(), "ExactInt division by zero");
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, o) {
            if let (Some(q), Some(r)) = (a.checked_div(*b), a.checked_rem(*b)) {
                return (ExactInt::Small(q), ExactInt::Small(r));
            }
        }
        let (an, al) = self.to_sign_limbs();
        let (bn, bl) = o.to_sign_limbs();
        let (ql, rl) = Self::div_rem_mag(&al, &bl);
        (Self::normalize(an ^ bn, ql), Self::normalize(an, rl))
    }

    /// Floor division (towards -inf), requires `o > 0`.
    pub fn div_floor(&self, o: &Self) -> Self {
        assert!(o.is_pos(), "div_floor requires positive divisor");
        let (q, r) = self.div_rem_trunc(o);
        if r.is_neg() {
            q.sub(&ExactInt::ONE)
        } else {
            q
        }
    }

    /// Ceil division (towards +inf), requires `o > 0`.
    pub fn div_ceil(&self, o: &Self) -> Self {
        assert!(o.is_pos(), "div_ceil requires positive divisor");
        let (q, r) = self.div_rem_trunc(o);
        if r.is_pos() {
            q.add(&ExactInt::ONE)
        } else {
            q
        }
    }

    pub fn gcd(&self, o: &Self) -> Self {
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, o) {
            let mut x = a.unsigned_abs();
            let mut y = b.unsigned_abs();
            while y != 0 {
                let t = x % y;
                x = y;
                y = t;
            }
            return Self::from_u128(x);
        }
        let mut x = self.abs();
        let mut y = o.abs();
        while !y.is_zero() {
            let (_, r) = x.div_rem_trunc(&y);
            x = y;
            y = r;
        }
        x
    }
}

impl PartialEq for ExactInt {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl PartialOrd for ExactInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExactInt {
    fn cmp(&self, other: &Self) -> Ordering {
        if let (ExactInt::Small(a), ExactInt::Small(b)) = (self, other) {
            return a.cmp(b);
        }
        let (an, al) = self.to_sign_limbs();
        let (bn, bl) = other.to_sign_limbs();
        match (an, bn) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => Self::cmp_mag(&al, &bl),
            (true, true) => Self::cmp_mag(&bl, &al),
        }
    }
}

impl fmt::Display for ExactInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExactInt::Small(v) => write!(f, "{}", v),
            ExactInt::Big { neg, limbs } => {
                if *neg {
                    write!(f, "-")?;
                }
                let mut cur = limbs.clone();
                let ten = [10u32];
                let mut digits = Vec::new();
                while !cur.is_empty() {
                    let (q, r) = Self::div_rem_mag(&cur, &ten);
                    let d = *r.first().unwrap_or(&0) as u8;
                    digits.push((b'0' + d) as char);
                    cur = q;
                }
                if digits.is_empty() {
                    write!(f, "0")
                } else {
                    for ch in digits.into_iter().rev() {
                        write!(f, "{}", ch)?;
                    }
                    Ok(())
                }
            }
        }
    }
}

impl fmt::Debug for ExactInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self)
    }
}

// ============================================================================
// 2. Exact Reduced Rational (ExactRat)
// ============================================================================

#[derive(Clone, Eq, PartialEq)]
pub struct ExactRat {
    pub num: ExactInt,
    pub den: ExactInt, // Invariant: den > 0, gcd(|num|, den) == 1
}

impl ExactRat {
    pub fn zero() -> Self {
        Self { num: ExactInt::ZERO, den: ExactInt::ONE }
    }

    pub fn one() -> Self {
        Self { num: ExactInt::ONE, den: ExactInt::ONE }
    }

    pub fn from_int(n: ExactInt) -> Self {
        Self { num: n, den: ExactInt::ONE }
    }

    pub fn from_i64(n: i64) -> Self {
        Self { num: ExactInt::from_i64(n), den: ExactInt::ONE }
    }

    pub fn new(num: ExactInt, den: ExactInt) -> Self {
        assert!(!den.is_zero(), "ExactRat denominator cannot be zero");
        if num.is_zero() {
            return Self::zero();
        }
        let (n, d) = if den.is_neg() {
            (num.neg(), den.neg())
        } else {
            (num, den)
        };
        if d.is_one() {
            return Self { num: n, den: d };
        }
        let g = n.gcd(&d);
        if g.is_one() {
            Self { num: n, den: d }
        } else {
            let (rn, _) = n.div_rem_trunc(&g);
            let (rd, _) = d.div_rem_trunc(&g);
            Self { num: rn, den: rd }
        }
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.num.is_zero()
    }

    #[inline]
    pub fn is_pos(&self) -> bool {
        self.num.is_pos()
    }

    #[inline]
    pub fn is_neg(&self) -> bool {
        self.num.is_neg()
    }

    #[inline]
    pub fn is_int(&self) -> bool {
        self.den.is_one()
    }

    pub fn neg(&self) -> Self {
        Self { num: self.num.neg(), den: self.den.clone() }
    }

    pub fn add(&self, o: &Self) -> Self {
        if self.is_zero() {
            return o.clone();
        }
        if o.is_zero() {
            return self.clone();
        }
        if self.den == o.den {
            return Self::new(self.num.add(&o.num), self.den.clone());
        }
        let n = self.num.mul(&o.den).add(&o.num.mul(&self.den));
        let d = self.den.mul(&o.den);
        Self::new(n, d)
    }

    pub fn sub(&self, o: &Self) -> Self {
        self.add(&o.neg())
    }

    pub fn mul(&self, o: &Self) -> Self {
        if self.is_zero() || o.is_zero() {
            return Self::zero();
        }
        Self::new(self.num.mul(&o.num), self.den.mul(&o.den))
    }

    pub fn div(&self, o: &Self) -> Self {
        assert!(!o.is_zero(), "ExactRat division by zero");
        Self::new(self.num.mul(&o.den), self.den.mul(&o.num))
    }

    pub fn floor(&self) -> ExactInt {
        if self.den.is_one() {
            self.num.clone()
        } else {
            self.num.div_floor(&self.den)
        }
    }

    pub fn ceil(&self) -> ExactInt {
        if self.den.is_one() {
            self.num.clone()
        } else {
            self.num.div_ceil(&self.den)
        }
    }
}

impl PartialOrd for ExactRat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExactRat {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.den == other.den {
            self.num.cmp(&other.num)
        } else {
            self.num.mul(&other.den).cmp(&other.num.mul(&self.den))
        }
    }
}

impl fmt::Display for ExactRat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den.is_one() {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

impl fmt::Debug for ExactRat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self)
    }
}

// ============================================================================
// 3. Exact Integer Interval Arithmetic (Non-Linear *, /, %, &, >> Powerhouse)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interval {
    pub lo: Option<ExactInt>,
    pub hi: Option<ExactInt>,
}

impl Interval {
    pub fn top() -> Self {
        Self { lo: None, hi: None }
    }

    pub fn point(v: ExactInt) -> Self {
        Self { lo: Some(v.clone()), hi: Some(v) }
    }

    pub fn range(lo: ExactInt, hi: ExactInt) -> Self {
        Self { lo: Some(lo), hi: Some(hi) }
    }

    pub fn non_neg() -> Self {
        Self { lo: Some(ExactInt::ZERO), hi: None }
    }

    pub fn is_empty(&self) -> bool {
        match (&self.lo, &self.hi) {
            (Some(l), Some(h)) => l > h,
            _ => false,
        }
    }

    pub fn intersect(&self, o: &Self) -> Self {
        let lo = match (&self.lo, &o.lo) {
            (Some(a), Some(b)) => Some(a.max(b).clone()),
            (Some(a), None) => Some(a.clone()),
            (None, Some(b)) => Some(b.clone()),
            (None, None) => None,
        };
        let hi = match (&self.hi, &o.hi) {
            (Some(a), Some(b)) => Some(a.min(b).clone()),
            (Some(a), None) => Some(a.clone()),
            (None, Some(b)) => Some(b.clone()),
            (None, None) => None,
        };
        Self { lo, hi }
    }

    pub fn add(&self, o: &Self) -> Self {
        let lo = match (&self.lo, &o.lo) {
            (Some(a), Some(b)) => Some(a.add(b)),
            _ => None,
        };
        let hi = match (&self.hi, &o.hi) {
            (Some(a), Some(b)) => Some(a.add(b)),
            _ => None,
        };
        Self { lo, hi }
    }

    pub fn sub(&self, o: &Self) -> Self {
        let lo = match (&self.lo, &o.hi) {
            (Some(a), Some(b)) => Some(a.sub(b)),
            _ => None,
        };
        let hi = match (&self.hi, &o.lo) {
            (Some(a), Some(b)) => Some(a.sub(b)),
            _ => None,
        };
        Self { lo, hi }
    }

    pub fn neg(&self) -> Self {
        Self {
            lo: self.hi.as_ref().map(|h| h.neg()),
            hi: self.lo.as_ref().map(|l| l.neg()),
        }
    }

    pub fn mul(&self, o: &Self) -> Self {
        if let (Some(al), Some(ah), Some(bl), Some(bh)) = (&self.lo, &self.hi, &o.lo, &o.hi) {
            let c1 = al.mul(bl);
            let c2 = al.mul(bh);
            let c3 = ah.mul(bl);
            let c4 = ah.mul(bh);
            let lo = c1.clone().min(c2.clone()).min(c3.clone()).min(c4.clone());
            let hi = c1.max(c2).max(c3).max(c4);
            return Self { lo: Some(lo), hi: Some(hi) };
        }
        // Handle non-negative * non-negative lower bound even if upper is unbounded
        if let (Some(al), Some(bl)) = (&self.lo, &o.lo) {
            if !al.is_neg() && !bl.is_neg() {
                return Self { lo: Some(al.mul(bl)), hi: None };
            }
        }
        Self::top()
    }

    /// Sound interval for truncating division `self / o` when `0` is not in `o`.
    pub fn div_trunc(&self, o: &Self) -> Self {
        let Some(bl) = &o.lo else { return Self::top(); };
        // Facts that contradict each other can leave no divisor at all.
        if bl.is_pos() && o.hi.as_ref().is_none_or(|bh| bh.is_pos()) {
            // Divisor strictly positive
            let lo = match (&self.lo, &o.hi) {
                (Some(al), Some(bh)) if !al.is_neg() => Some(al.div_rem_trunc(bh).0),
                (Some(al), _) if al.is_neg() => Some(al.div_rem_trunc(bl).0),
                (Some(al), None) if !al.is_neg() => Some(ExactInt::ZERO),
                _ => None,
            };
            let hi = match (&self.hi, &o.hi) {
                (Some(ah), _) if !ah.is_neg() => Some(ah.div_rem_trunc(bl).0),
                (Some(ah), Some(bh)) if ah.is_neg() => Some(ah.div_rem_trunc(bh).0),
                (Some(ah), None) if ah.is_neg() => Some(ExactInt::ZERO),
                _ => None,
            };
            return Self { lo, hi };
        }
        Self::top()
    }

    /// Sound interval for remainder `self % o` when `o > 0`.
    pub fn rem_trunc(&self, o: &Self) -> Self {
        let Some(bl) = &o.lo else { return Self::top(); };
        if !bl.is_pos() {
            return Self::top();
        }
        let non_neg_a = self.lo.as_ref().is_some_and(|l| !l.is_neg());
        let hi_bound = o.hi.as_ref().map(|bh| bh.sub(&ExactInt::ONE));
        if non_neg_a {
            let hi = match (&self.hi, &hi_bound) {
                (Some(ah), Some(bh)) => Some(ah.min(bh).clone()),
                (Some(ah), None) => Some(ah.clone()),
                (None, Some(bh)) => Some(bh.clone()),
                (None, None) => None,
            };
            Self { lo: Some(ExactInt::ZERO), hi }
        } else if let Some(bh) = hi_bound {
            Self { lo: Some(bh.neg()), hi: Some(bh) }
        } else {
            Self::top()
        }
    }

    /// Sound interval for non-negative bitwise AND `self & mask`.
    pub fn bitand(&self, o: &Self) -> Self {
        let a_nn = self.lo.as_ref().is_some_and(|l| !l.is_neg());
        let b_nn = o.lo.as_ref().is_some_and(|l| !l.is_neg());
        if a_nn && b_nn {
            let hi = match (&self.hi, &o.hi) {
                (Some(ah), Some(bh)) => Some(ah.min(bh).clone()),
                (Some(ah), None) => Some(ah.clone()),
                (None, Some(bh)) => Some(bh.clone()),
                (None, None) => None,
            };
            Self { lo: Some(ExactInt::ZERO), hi }
        } else {
            Self::top()
        }
    }

    /// Sound interval for non-negative right shift `self >> k` (constant k >= 0).
    pub fn shr_const(&self, k: u32) -> Self {
        if self.lo.as_ref().is_some_and(|l| !l.is_neg()) && k < 64 {
            let div = ExactInt::from_u128(1u128 << k);
            Self {
                lo: self.lo.as_ref().map(|l| l.div_rem_trunc(&div).0),
                hi: self.hi.as_ref().map(|h| h.div_rem_trunc(&div).0),
            }
        } else {
            Self::top()
        }
    }
}

// ============================================================================
// 4. Dutertre–de Moura Incremental Sparse Simplex + Integer Completeness
// ============================================================================

pub type ArithVar = usize;
pub type ReasonId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimplexResult {
    Sat,
    Unsat(Vec<ReasonId>),
    Unknown,
}

#[derive(Debug, Clone)]
enum TrailEntry {
    SetLower { var: ArithVar, prev: Option<(ExactRat, ReasonId)> },
    SetUpper { var: ArithVar, prev: Option<(ExactRat, ReasonId)> },
}

/// Incremental sparse Dual Simplex solver over Q with integer bound tightening,
/// Bland's anti-cycling rule, push/pop backtracking, Farkas unsat cores,
/// GCD infeasibility test, and bounded Branch-and-Bound for QF_LIA completeness.
#[derive(Clone)]
pub struct Simplex {
    num_vars: usize,
    is_int: Vec<bool>,
    is_basic: Vec<bool>,
    /// For basic var `v`, `rows[v]` stores non-basic terms `(nb, coeff)` such that `v = sum(coeff * nb)`.
    rows: Vec<Vec<(ArithVar, ExactRat)>>,
    /// For non-basic var `nb`, `col_uses[nb]` lists basic vars whose row mentions `nb`.
    col_uses: Vec<Vec<ArithVar>>,
    lower: Vec<Option<(ExactRat, ReasonId)>>,
    upper: Vec<Option<(ExactRat, ReasonId)>>,
    val: Vec<ExactRat>,
    /// Deduplication map for linear expressions -> slack variable.
    expr_slacks: HashMap<Vec<(ArithVar, ExactInt)>, ArithVar>,
    trail: Vec<TrailEntry>,
    marks: Vec<usize>,
    pivot_limit: usize,
}

impl Simplex {
    pub fn new() -> Self {
        Self {
            num_vars: 0,
            is_int: Vec::new(),
            is_basic: Vec::new(),
            rows: Vec::new(),
            col_uses: Vec::new(),
            lower: Vec::new(),
            upper: Vec::new(),
            val: Vec::new(),
            expr_slacks: HashMap::new(),
            trail: Vec::new(),
            marks: Vec::new(),
            pivot_limit: 8000,
        }
    }

    pub fn new_var(&mut self, is_int: bool) -> ArithVar {
        let id = self.num_vars;
        self.num_vars += 1;
        self.is_int.push(is_int);
        self.is_basic.push(false);
        self.rows.push(Vec::new());
        self.col_uses.push(Vec::new());
        self.lower.push(None);
        self.upper.push(None);
        self.val.push(ExactRat::zero());
        id
    }

    pub fn push(&mut self) {
        self.marks.push(self.trail.len());
    }

    pub fn pop(&mut self) {
        if let Some(mark) = self.marks.pop() {
            while self.trail.len() > mark {
                match self.trail.pop().unwrap() {
                    TrailEntry::SetLower { var, prev } => self.lower[var] = prev,
                    TrailEntry::SetUpper { var, prev } => self.upper[var] = prev,
                }
            }
        }
    }

    pub fn val(&self, v: ArithVar) -> &ExactRat {
        &self.val[v]
    }

    pub fn num_vars(&self) -> usize {
        self.num_vars
    }

    /// Ensures a basic/tracked variable exists representing `sum(c_i * x_i)`.
    /// Returns `(var, scale)` where `expr = scale * var` (or creates a slack var).
    pub fn get_or_create_linear(&mut self, mut terms: Vec<(ArithVar, ExactInt)>) -> (ArithVar, ExactInt) {
        // Combine duplicate vars and drop zero coeffs
        terms.sort_by_key(|(v, _)| *v);
        let mut combined: Vec<(ArithVar, ExactInt)> = Vec::new();
        for (v, c) in terms {
            if c.is_zero() {
                continue;
            }
            if let Some(last) = combined.last_mut() {
                if last.0 == v {
                    last.1 = last.1.add(&c);
                    if last.1.is_zero() {
                        combined.pop();
                    }
                    continue;
                }
            }
            combined.push((v, c));
        }

        if combined.len() == 1 {
            return (combined[0].0, combined[0].1.clone());
        }

        if let Some(&existing) = self.expr_slacks.get(&combined) {
            return (existing, ExactInt::ONE);
        }

        // Compute slack var = sum(c_i * x_i) expressed in terms of CURRENT non-basic vars!
        let all_int = combined.iter().all(|(v, _)| self.is_int[*v]);
        let slack = self.new_var(all_int);
        self.is_basic[slack] = true;

        let mut expanded: HashMap<ArithVar, ExactRat> = HashMap::new();
        let mut init_val = ExactRat::zero();
        for (v, c) in &combined {
            let cr = ExactRat::from_int(c.clone());
            init_val = init_val.add(&cr.mul(&self.val[*v]));
            if self.is_basic[*v] {
                for (nb, coeff) in &self.rows[*v] {
                    let prod = cr.mul(coeff);
                    let entry = expanded.entry(*nb).or_insert_with(ExactRat::zero);
                    *entry = entry.add(&prod);
                }
            } else {
                let entry = expanded.entry(*v).or_insert_with(ExactRat::zero);
                *entry = entry.add(&cr);
            }
        }
        let mut row: Vec<(ArithVar, ExactRat)> = expanded
            .into_iter()
            .filter(|(_, c)| !c.is_zero())
            .collect();
        row.sort_by_key(|(v, _)| *v);
        for (nb, _) in &row {
            self.col_uses[*nb].push(slack);
        }
        self.rows[slack] = row;
        self.val[slack] = init_val;
        self.expr_slacks.insert(combined, slack);
        (slack, ExactInt::ONE)
    }

    /// Asserts `sum(c_i * x_i) <= rhs`.
    pub fn assert_le(
        &mut self,
        terms: Vec<(ArithVar, ExactInt)>,
        rhs: ExactInt,
        reason: ReasonId,
    ) -> SimplexResult {
        if terms.is_empty() {
            return if ExactInt::ZERO <= rhs {
                SimplexResult::Sat
            } else {
                SimplexResult::Unsat(vec![reason])
            };
        }
        let (v, scale) = self.get_or_create_linear(terms);
        if scale.is_pos() {
            let bound = ExactRat::new(rhs, scale);
            self.assert_upper(v, bound, reason)
        } else {
            // Dividing by negative flips <= to >=
            let bound = ExactRat::new(rhs, scale);
            self.assert_lower(v, bound, reason)
        }
    }

    /// Asserts `sum(c_i * x_i) >= rhs`.
    pub fn assert_ge(
        &mut self,
        terms: Vec<(ArithVar, ExactInt)>,
        rhs: ExactInt,
        reason: ReasonId,
    ) -> SimplexResult {
        let neg_terms: Vec<(ArithVar, ExactInt)> = terms.into_iter().map(|(v, c)| (v, c.neg())).collect();
        self.assert_le(neg_terms, rhs.neg(), reason)
    }

    /// Asserts `sum(c_i * x_i) == rhs`.
    pub fn assert_eq(
        &mut self,
        terms: Vec<(ArithVar, ExactInt)>,
        rhs: ExactInt,
        reason: ReasonId,
    ) -> SimplexResult {
        // Quick GCD integer infeasibility pre-test: if all vars are int and gcd(coeffs) !| rhs -> UNSAT!
        if !terms.is_empty() && terms.iter().all(|(v, _)| self.is_int[*v]) {
            let mut g = ExactInt::ZERO;
            for (_, c) in &terms {
                g = g.gcd(c);
            }
            if !g.is_zero() && !g.is_one() {
                let (_, rem) = rhs.div_rem_trunc(&g);
                if !rem.is_zero() {
                    return SimplexResult::Unsat(vec![reason]);
                }
            }
        }
        let r1 = self.assert_le(terms.clone(), rhs.clone(), reason);
        if !matches!(r1, SimplexResult::Sat) {
            return r1;
        }
        self.assert_ge(terms, rhs, reason)
    }

    pub fn assert_lower(&mut self, v: ArithVar, mut bound: ExactRat, reason: ReasonId) -> SimplexResult {
        if self.is_int[v] && !bound.is_int() {
            bound = ExactRat::from_int(bound.ceil());
        }
        if let Some((cur, _)) = &self.lower[v] {
            if bound <= *cur {
                return SimplexResult::Sat;
            }
        }
        if let Some((up, up_r)) = &self.upper[v] {
            if bound > *up {
                let mut core = vec![reason];
                if *up_r != reason {
                    core.push(*up_r);
                }
                return SimplexResult::Unsat(core);
            }
        }
        let prev = self.lower[v].replace((bound.clone(), reason));
        self.trail.push(TrailEntry::SetLower { var: v, prev });
        if !self.is_basic[v] && self.val[v] < bound {
            self.update_nonbasic(v, bound);
        }
        SimplexResult::Sat
    }

    pub fn assert_upper(&mut self, v: ArithVar, mut bound: ExactRat, reason: ReasonId) -> SimplexResult {
        if self.is_int[v] && !bound.is_int() {
            bound = ExactRat::from_int(bound.floor());
        }
        if let Some((cur, _)) = &self.upper[v] {
            if bound >= *cur {
                return SimplexResult::Sat;
            }
        }
        if let Some((lo, lo_r)) = &self.lower[v] {
            if bound < *lo {
                let mut core = vec![reason];
                if *lo_r != reason {
                    core.push(*lo_r);
                }
                return SimplexResult::Unsat(core);
            }
        }
        let prev = self.upper[v].replace((bound.clone(), reason));
        self.trail.push(TrailEntry::SetUpper { var: v, prev });
        if !self.is_basic[v] && self.val[v] > bound {
            self.update_nonbasic(v, bound);
        }
        SimplexResult::Sat
    }

    fn update_nonbasic(&mut self, nb: ArithVar, new_val: ExactRat) {
        let delta = new_val.sub(&self.val[nb]);
        self.val[nb] = new_val;
        if delta.is_zero() {
            return;
        }
        let uses = self.col_uses[nb].clone();
        for b in uses {
            if let Ok(idx) = self.rows[b].binary_search_by_key(&nb, |(v, _)| *v) {
                let coeff = self.rows[b][idx].1.clone();
                let cur = self.val[b].clone();
                self.val[b] = cur.add(&coeff.mul(&delta));
            }
        }
    }

    /// Dual Simplex over Q using Bland's rule (lowest-index basic & non-basic).
    pub fn check_lra(&mut self) -> SimplexResult {
        let mut pivots = 0usize;
        loop {
            // Snap any out-of-bounds non-basic var (can happen after pop())
            for nb in 0..self.num_vars {
                if self.is_basic[nb] {
                    continue;
                }
                if let Some((lo, _)) = &self.lower[nb] {
                    if self.val[nb] < *lo {
                        let target = lo.clone();
                        self.update_nonbasic(nb, target);
                    }
                }
                if let Some((up, _)) = &self.upper[nb] {
                    if self.val[nb] > *up {
                        let target = up.clone();
                        self.update_nonbasic(nb, target);
                    }
                }
            }

            // Pick lowest-index violated basic variable (Bland's rule)
            let mut violated: Option<(ArithVar, bool)> = None; // (var, below_lower)
            for b in 0..self.num_vars {
                if !self.is_basic[b] {
                    continue;
                }
                if let Some((lo, _)) = &self.lower[b] {
                    if self.val[b] < *lo {
                        violated = Some((b, true));
                        break;
                    }
                }
                if let Some((up, _)) = &self.upper[b] {
                    if self.val[b] > *up {
                        violated = Some((b, false));
                        break;
                    }
                }
            }

            let Some((b, below_lower)) = violated else {
                return SimplexResult::Sat;
            };

            if pivots >= self.pivot_limit {
                return SimplexResult::Unknown;
            }

            // Find lowest-index non-basic variable in row `b` that can move `b` toward its bound
            let mut enter: Option<ArithVar> = None;
            for (nb, coeff) in &self.rows[b] {
                let can_move = if below_lower {
                    if coeff.is_pos() {
                        self.upper[*nb].as_ref().map_or(true, |(u, _)| self.val[*nb] < *u)
                    } else {
                        self.lower[*nb].as_ref().map_or(true, |(l, _)| self.val[*nb] > *l)
                    }
                } else if coeff.is_pos() {
                    self.lower[*nb].as_ref().map_or(true, |(l, _)| self.val[*nb] > *l)
                } else {
                    self.upper[*nb].as_ref().map_or(true, |(u, _)| self.val[*nb] < *u)
                };
                if can_move {
                    enter = Some(*nb);
                    break;
                }
            }

            let Some(nb) = enter else {
                // Exact Farkas infeasibility explanation!
                let mut core: Vec<ReasonId> = Vec::new();
                let mut push_r = |r: ReasonId| {
                    if !core.contains(&r) {
                        core.push(r);
                    }
                };
                if below_lower {
                    if let Some((_, r)) = &self.lower[b] {
                        push_r(*r);
                    }
                    for (nb_v, coeff) in &self.rows[b] {
                        if coeff.is_pos() {
                            if let Some((_, r)) = &self.upper[*nb_v] {
                                push_r(*r);
                            }
                        } else if let Some((_, r)) = &self.lower[*nb_v] {
                            push_r(*r);
                        }
                    }
                } else {
                    if let Some((_, r)) = &self.upper[b] {
                        push_r(*r);
                    }
                    for (nb_v, coeff) in &self.rows[b] {
                        if coeff.is_pos() {
                            if let Some((_, r)) = &self.lower[*nb_v] {
                                push_r(*r);
                            }
                        } else if let Some((_, r)) = &self.upper[*nb_v] {
                            push_r(*r);
                        }
                    }
                }
                return SimplexResult::Unsat(core);
            };

            let target = if below_lower {
                self.lower[b].as_ref().unwrap().0.clone()
            } else {
                self.upper[b].as_ref().unwrap().0.clone()
            };
            self.pivot_and_update(b, nb, target);
            pivots += 1;
        }
    }

    /// Pivots basic `b` with non-basic `nb`, setting `val[b] = target`.
    fn pivot_and_update(&mut self, b: ArithVar, nb: ArithVar, target: ExactRat) {
        let old_row = std::mem::take(&mut self.rows[b]);
        let mut a_bn = ExactRat::zero();
        for (v, c) in &old_row {
            if *v == nb {
                a_bn = c.clone();
                break;
            }
        }
        assert!(!a_bn.is_zero(), "pivot coefficient cannot be zero");

        let theta = target.sub(&self.val[b]).div(&a_bn);
        self.val[b] = target;
        self.val[nb] = self.val[nb].add(&theta);

        // Remove `b` from col_uses of its old non-basics
        for (v, _) in &old_row {
            self.col_uses[*v].retain(|&x| x != b);
        }

        // New row for `nb`: nb = (1/a_bn)*b - sum_{k != nb} (a_bk / a_bn)*k
        let inv = ExactRat::one().div(&a_bn);
        let mut new_nb_row: Vec<(ArithVar, ExactRat)> = Vec::with_capacity(old_row.len());
        new_nb_row.push((b, inv.clone()));
        for (v, c) in old_row {
            if v != nb {
                new_nb_row.push((v, c.div(&a_bn).neg()));
            }
        }
        new_nb_row.sort_by_key(|(v, _)| *v);

        self.is_basic[b] = false;
        self.is_basic[nb] = true;
        self.rows[nb] = new_nb_row.clone();
        for (v, _) in &new_nb_row {
            self.col_uses[*v].push(nb);
        }

        // Substitute `nb` into all other basic rows that referenced `nb`
        let affected = std::mem::take(&mut self.col_uses[nb]);
        for other_b in affected {
            if other_b == b || other_b == nb || !self.is_basic[other_b] {
                continue;
            }
            let pos = match self.rows[other_b].binary_search_by_key(&nb, |(v, _)| *v) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let coeff = self.rows[other_b][pos].1.clone();
            // Update value of other_b
            self.val[other_b] = self.val[other_b].add(&coeff.mul(&theta));

            // Rebuild row[other_b] += coeff * new_nb_row (removing nb)
            let mut map: HashMap<ArithVar, ExactRat> = HashMap::new();
            for (v, c) in self.rows[other_b].drain(..) {
                if v != nb {
                    map.insert(v, c);
                }
            }
            for (v, c) in &new_nb_row {
                let delta = coeff.mul(c);
                let existed = map.contains_key(v);
                let entry = map.entry(*v).or_insert_with(ExactRat::zero);
                *entry = entry.add(&delta);
                if entry.is_zero() {
                    map.remove(v);
                    if existed {
                        self.col_uses[*v].retain(|&x| x != other_b);
                    }
                } else if !existed {
                    self.col_uses[*v].push(other_b);
                }
            }
            let mut rebuilt: Vec<(ArithVar, ExactRat)> = map.into_iter().collect();
            rebuilt.sort_by_key(|(v, _)| *v);
            self.rows[other_b] = rebuilt;
        }
    }

    /// Full QF_LIA check: LRA Simplex + bounded Branch-and-Bound for fractional integer vars.
    pub fn check_lia(&mut self, max_branches: usize) -> SimplexResult {
        let mut budget = max_branches;
        self.check_lia_rec(&mut budget)
    }

    fn check_lia_rec(&mut self, budget: &mut usize) -> SimplexResult {
        match self.check_lra() {
            SimplexResult::Sat => {}
            other => return other,
        }
        // Find first integer variable with a fractional value
        let frac = (0..self.num_vars).find(|&v| self.is_int[v] && !self.val[v].is_int());
        let Some(v) = frac else {
            return SimplexResult::Sat;
        };
        if *budget == 0 {
            return SimplexResult::Unknown;
        }
        *budget -= 1;

        let fl = ExactRat::from_int(self.val[v].floor());
        let cl = ExactRat::from_int(self.val[v].ceil());
        let synthetic_reason = usize::MAX;

        // Branch 1: v <= floor(val[v])
        self.push();
        let r1 = match self.assert_upper(v, fl, synthetic_reason) {
            SimplexResult::Sat => self.check_lia_rec(budget),
            other => other,
        };
        if matches!(r1, SimplexResult::Sat) {
            // Keep the integral model values before popping!
            let saved_vals = self.val.clone();
            self.pop();
            self.val = saved_vals;
            return SimplexResult::Sat;
        }
        self.pop();

        // Branch 2: v >= ceil(val[v])
        self.push();
        let r2 = match self.assert_lower(v, cl, synthetic_reason) {
            SimplexResult::Sat => self.check_lia_rec(budget),
            other => other,
        };
        if matches!(r2, SimplexResult::Sat) {
            let saved_vals = self.val.clone();
            self.pop();
            self.val = saved_vals;
            return SimplexResult::Sat;
        }
        self.pop();

        match (r1, r2) {
            (SimplexResult::Unsat(mut c1), SimplexResult::Unsat(c2)) => {
                c1.retain(|&r| r != synthetic_reason);
                for r in c2 {
                    if r != synthetic_reason && !c1.contains(&r) {
                        c1.push(r);
                    }
                }
                SimplexResult::Unsat(c1)
            }
            _ => SimplexResult::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_int_overflow_promotion_to_bigint() {
        let a = ExactInt::from_i128(i128::MAX);
        let b = a.mul(&a);
        assert!(b.to_i128().is_none());
        let (q, r) = b.div_rem_trunc(&a);
        assert_eq!(q, a);
        assert!(r.is_zero());
    }

    #[test]
    fn simplex_proves_midpoint_in_bounds() {
        // lo >= 0, lo < hi, hi <= n, 2*q <= hi - lo, hi - lo <= 2*q + 1, mid = lo + q
        // Goal: !(0 <= mid < n) -> i.e. mid >= n must be UNSAT!
        let mut s = Simplex::new();
        let lo = s.new_var(true);
        let hi = s.new_var(true);
        let n = s.new_var(true);
        let q = s.new_var(true);
        let mid = s.new_var(true);

        assert_eq!(s.assert_ge(vec![(lo, ExactInt::ONE)], ExactInt::ZERO, 1), SimplexResult::Sat);
        // lo - hi <= -1
        assert_eq!(s.assert_le(vec![(lo, ExactInt::ONE), (hi, ExactInt::from_i64(-1))], ExactInt::from_i64(-1), 2), SimplexResult::Sat);
        // hi - n <= 0
        assert_eq!(s.assert_le(vec![(hi, ExactInt::ONE), (n, ExactInt::from_i64(-1))], ExactInt::ZERO, 3), SimplexResult::Sat);
        // 2*q - hi + lo <= 0
        assert_eq!(s.assert_le(vec![(q, ExactInt::from_i64(2)), (hi, ExactInt::from_i64(-1)), (lo, ExactInt::ONE)], ExactInt::ZERO, 4), SimplexResult::Sat);
        // hi - lo - 2*q <= 1
        assert_eq!(s.assert_le(vec![(hi, ExactInt::ONE), (lo, ExactInt::from_i64(-1)), (q, ExactInt::from_i64(-2))], ExactInt::ONE, 5), SimplexResult::Sat);
        // mid - lo - q == 0
        assert_eq!(s.assert_eq(vec![(mid, ExactInt::ONE), (lo, ExactInt::from_i64(-1)), (q, ExactInt::from_i64(-1))], ExactInt::ZERO, 6), SimplexResult::Sat);
        // Negated goal: mid - n >= 0
        assert_eq!(s.assert_ge(vec![(mid, ExactInt::ONE), (n, ExactInt::from_i64(-1))], ExactInt::ZERO, 7), SimplexResult::Sat);

        match s.check_lia(64) {
            SimplexResult::Unsat(core) => assert!(!core.is_empty()),
            other => panic!("expected Unsat, got {:?}", other),
        }
    }

    #[test]
    fn simplex_gcd_and_branch_and_bound() {
        let mut s = Simplex::new();
        let x = s.new_var(true);
        let y = s.new_var(true);
        // 2x + 2y == 1 -> instant GCD unsat!
        assert!(matches!(
            s.assert_eq(vec![(x, ExactInt::from_i64(2)), (y, ExactInt::from_i64(2))], ExactInt::ONE, 1),
            SimplexResult::Unsat(_)
        ));

        // 2x >= 1 && 2x <= 1 -> integer tightening makes x >= 1 && x <= 0 -> Unsat!
        let mut s2 = Simplex::new();
        let z = s2.new_var(true);
        let _ = s2.assert_ge(vec![(z, ExactInt::from_i64(2))], ExactInt::ONE, 1);
        let r = s2.assert_le(vec![(z, ExactInt::from_i64(2))], ExactInt::ONE, 2);
        assert!(matches!(r, SimplexResult::Unsat(_)) || matches!(s2.check_lia(16), SimplexResult::Unsat(_)));
    }
}
