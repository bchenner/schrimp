// Runs every function of avx2.smp, built with and without its `@target(avx2)`, on the same input: results, slices
// and the messages of the traps must be the same, bit for bit. Only a NaN may have any bits.
#![deny(warnings)]
mod with;
mod without;
use std::panic::{AssertUnwindSafe, catch_unwind, set_hook};

trait Bits {
    fn bits(&self, to: &mut Vec<u64>);
}
impl Bits for () {
    fn bits(&self, _: &mut Vec<u64>) {}
}
impl<T: Bits> Bits for Vec<T> {
    fn bits(&self, to: &mut Vec<u64>) {
        self.iter().for_each(|x| x.bits(to));
    }
}
macro_rules! bits_of {
    ($($t:ty: |$x:ident| $bits:expr),*) => { $(impl Bits for $t { fn bits(&self, to: &mut Vec<u64>) { let $x = *self; to.push($bits) } })* };
}
bits_of!(u8: |x| x as u64, i32: |x| x as u64, f32: |x| if x.is_nan() { u64::MAX } else { x.to_bits() as u64 }, f64: |x| if x.is_nan() { u64::MAX } else { x.to_bits() });

/// What `f` returned and left in `out`, and the message if it trapped.
fn run<R: Bits, O: Bits + Clone>(out: &O, f: impl FnOnce(&mut O) -> R) -> (Vec<u64>, String) {
    let mut out = out.clone();
    let mut bits = Vec::new();
    let trap = match catch_unwind(AssertUnwindSafe(|| f(&mut out))) {
        Ok(r) => {
            r.bits(&mut bits);
            String::new()
        }
        Err(e) => match (e.downcast_ref::<String>(), e.downcast_ref::<&str>()) {
            (Some(s), _) => s.clone(),
            (_, Some(s)) => s.to_string(),
            _ => "a trap".to_string(),
        },
    };
    out.bits(&mut bits);
    (bits, trap)
}

#[derive(Default)]
struct Seen {
    calls: usize,
    traps: usize,
    wrong: usize,
}
impl Seen {
    fn check(&mut self, call: &str, len: usize, a: (Vec<u64>, String), b: (Vec<u64>, String)) {
        self.calls += 1;
        self.traps += usize::from(!b.1.is_empty());
        if a != b {
            self.wrong += 1;
            let at = a.0.iter().zip(&b.0).position(|(x, y)| x != y);
            eprintln!("{call} with {len} elements: {:?} against {:?}, first other number at {at:?}", a.1, b.1);
        }
    }
}
macro_rules! same {
    ($seen:ident, $len:expr, $out:expr, |$m:ident, $o:ident| $call:expr) => {{
        let out = $out;
        let a = run(&out, |$o| { use crate::with as $m; $call });
        let b = run(&out, |$o| { use crate::without as $m; $call });
        $seen.check(stringify!($call), $len, a, b);
    }};
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) ^ self.0
    }
    fn list<T>(&mut self, n: usize, mut one: impl FnMut(u64) -> T) -> Vec<T> {
        (0..n).map(|_| one(self.next())).collect()
    }
    /// Numbers of a similar size, or any bits at all with the special numbers among them.
    fn f32s(&mut self, n: usize, any: bool) -> Vec<f32> {
        const EDGES: [f32; 10] = [0.0, -0.0, 1.0, -1.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MIN_POSITIVE, 1e-45, f32::MAX];
        self.list(n, |r| match any {
            true if r % 4 == 0 => EDGES[(r >> 8) as usize % 10],
            true => f32::from_bits((r >> 8) as u32),
            false => (r >> 8) as u16 as f32 / 16384.0 - 2.0,
        })
    }
}

fn main() {
    set_hook(Box::new(|_| {}));
    let mut seen = Seen::default();
    let mut random = Random(1);
    for len in (0..=40).chain([63, 64, 65, 511, 513, 1000, 2049]) {
        for round in 0..6 {
            let any = round % 2 == 1;
            // One element off, so that no slice starts where a wide vector would like it to. Sometimes the output is too short.
            let (xs, ys) = (random.f32s(len + 1, any), random.f32s(len + 1, any));
            let (xs, ys) = (&xs[1..], &ys[1..]);
            let doubles: Vec<f64> = xs.iter().map(|x| *x as f64 * 1.000000001).collect();
            let bytes = random.list(len, |r| r as u8);
            let mut ints = random.list(len, |r| (r % 2001) as i32 - 1000);
            let ints2 = random.list(len, |r| (r % 2001) as i32 - 1000);
            if any && len > 0 {
                ints[random.next() as usize % len] = i32::MAX - 5;
            }
            let short = if round == 4 { len.saturating_sub(1 + len / 3) } else { len };
            let (floats, k) = (ys[..short].to_vec(), ys.first().copied().unwrap_or(0.5));
            let alpha = [0, 255, 128, 77, 300, 1][round];
            let (w, h) = ([7, 5, 16, 1, 33, 3][round], len / [7, 5, 16, 1, 33, 3][round]);
            let nine = random.f32s(9, any);

            same!(seen, len, floats.clone(), |m, o| m::gain(xs, k, o));
            same!(seen, len, (), |m, _o| m::sum(xs));
            same!(seen, len, (), |m, _o| m::largest(xs));
            same!(seen, len, vec![0.0f64; short], |m, o| m::curve(&doubles, o));
            same!(seen, len, floats.clone(), |m, o| m::to_float(&bytes, o));
            same!(seen, len, bytes[..short].to_vec(), |m, o| m::to_bytes(xs, o));
            same!(seen, len, bytes[..short].to_vec(), |m, o| m::blend(&bytes, o, alpha));
            same!(seen, len, floats.clone(), |m, o| m::convolve(xs, w, h, &nine, o));
            same!(seen, len, (), |m, _o| m::dot(&ints, &ints2[..short]));
            same!(seen, len, vec![0i32; short], |m, o| m::scale(&ints, 1000, o));
            same!(seen, len, (), |m, _o| m::dot_wrapping(&ints, &ints2));
            same!(seen, len, floats.clone(), |m, o| m::saxpy4(xs, k, o));
            same!(seen, len, floats.clone(), |m, o| m::wave4(xs, o));
            same!(seen, len, floats.clone(), |m, o| m::fused4(xs, k, o));
            same!(seen, len, floats.clone(), |m, o| m::lift(xs, k, o));
            same!(seen, len, floats.clone(), |m, o| m::tiny_calls(xs, k, o));
            same!(seen, len, (), |m, _o| m::last_not_below(xs, 0.0f32));
            same!(seen, len, (), |m, _o| m::last_not_below(&bytes, 9u8));
            same!(seen, len, (), |m, _o| m::pairwise(xs));
            same!(seen, len, (), |m, _o| m::dot_proved(xs, &ys[..short]));
            same!(seen, len, (), |m, _o| m::length_squared(xs));
        }
    }
    println!("{{\"calls\":{},\"traps\":{}}}", seen.calls, seen.traps);
    std::process::exit(i32::from(seen.wrong > 0));
}
