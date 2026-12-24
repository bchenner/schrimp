// The program behind scripts/bench-target.mjs: `with` and `without` are tests/targets/avx2.smp with its `@target(avx2)`
// and without. Prints `[name, size, ns with, ns without]` for each kernel.
mod with;
mod without;
use std::hint::black_box;
use std::time::Instant;

/// The best time of one call for both, out of `runs` samples each, taken in turn.
fn best<O>(runs: usize, out: &mut O, f: [&dyn Fn(&mut O); 2]) -> [f64; 2] {
    let sample = |f: &dyn Fn(&mut O), calls: usize, out: &mut O| {
        let t = Instant::now();
        for _ in 0..calls {
            f(black_box(out));
        }
        t.elapsed().as_nanos() as f64
    };
    // The clock is coarse, so one sample is as many calls as take about a tenth of a millisecond.
    let mut calls = 1;
    while sample(f[1], calls, out) < 1e5 {
        calls *= 2;
    }
    let mut best = [f64::INFINITY; 2];
    for run in 0..runs {
        for k in [run % 2, 1 - run % 2] {
            best[k] = best[k].min(sample(f[k], calls, out) / calls as f64);
        }
    }
    best
}

macro_rules! kernel {
    ($rows:ident, $runs:ident, $name:expr, $size:expr, $out:expr, |$m:ident, $o:ident| $call:expr) => {{
        let mut out = $out;
        let [x, y] = best($runs, &mut out, [
            &|$o| { use crate::with as $m; black_box($call); },
            &|$o| { use crate::without as $m; black_box($call); },
        ]);
        $rows.push(format!("[\"{}\",\"{}\",{x},{y}]", $name, $size));
    }};
}

fn main() {
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(40);
    let mut seed = 7u32;
    let mut next = move || {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        seed >> 8
    };
    let n = 4096;
    let xs: Vec<f32> = (0..1 << 20).map(|_| next() as f32 / 8388608.0 - 1.0).collect();
    let doubles: Vec<f64> = xs[..n].iter().map(|x| *x as f64).collect();
    let bytes: Vec<u8> = (0..4 * n).map(|_| next() as u8).collect();
    let [a, b] = [0, 1].map(|_| (0..n).map(|_| next() as i32 % 1000 - 500).collect::<Vec<i32>>());
    let nine = [0.0625f32, 0.125, 0.0625, 0.125, 0.25, 0.125, 0.0625, 0.125, 0.0625];
    let (k, zero, side, alpha, thousand) = black_box((1.5f32, 0f32, 128usize, 77u32, 1000i32));
    let mut rows = Vec::new();

    kernel!(rows, runs, "gain", "4096 f32", vec![0f32; n], |m, o| m::gain(&xs[..n], k, o));
    kernel!(rows, runs, "gain", "256 f32", vec![0f32; 256], |m, o| m::gain(&xs[..256], k, o));
    kernel!(rows, runs, "gain", "32 f32", vec![0f32; 32], |m, o| m::gain(&xs[..32], k, o));
    kernel!(rows, runs, "gain", "4 f32", vec![0f32; 4], |m, o| m::gain(&xs[..4], k, o));
    kernel!(rows, runs, "gain", "1048576 f32", vec![0f32; 1 << 20], |m, o| m::gain(&xs, k, o));
    kernel!(rows, runs, "sum", "4096 f32", (), |m, _o| m::sum(&xs[..n]));
    kernel!(rows, runs, "largest", "4096 f32", (), |m, _o| m::largest(&xs[..n]));
    kernel!(rows, runs, "curve", "4096 f64", vec![0f64; n], |m, o| m::curve(&doubles, o));
    kernel!(rows, runs, "u8 to f32", "4096 RGBA pixels", vec![0f32; 4 * n], |m, o| m::to_float(&bytes, o));
    kernel!(rows, runs, "f32 to u8", "4096 RGBA pixels", vec![0u8; 4 * n], |m, o| m::to_bytes(&xs[..4 * n], o));
    kernel!(rows, runs, "blend", "4096 RGBA pixels", bytes.clone(), |m, o| m::blend(&bytes, o, alpha));
    kernel!(rows, runs, "3x3 convolution", "128 x 128 f32", vec![0f32; 128 * 128], |m, o| m::convolve(&xs[..128 * 128], side, side, &nine, o));
    kernel!(rows, runs, "dot, stops at an overflow", "4096 i32", (), |m, _o| m::dot(&a, &b));
    kernel!(rows, runs, "dot, wrapping", "4096 i32", (), |m, _o| m::dot_wrapping(&a, &b));
    kernel!(rows, runs, "scale, stops at an overflow", "4096 i32", vec![0i32; n], |m, o| m::scale(&a, thousand, o));
    kernel!(rows, runs, "F32x4: a * k + b", "4096 f32", vec![0f32; n], |m, o| m::saxpy4(&xs[..n], zero, o));
    kernel!(rows, runs, "F32x4: sin", "4096 f32", vec![0f32; n], |m, o| m::wave4(&xs[..n], o));
    kernel!(rows, runs, "F32x4: fma", "4096 f32", vec![0f32; n], |m, o| m::fused4(&xs[..n], zero, o));
    kernel!(rows, runs, "a small helper in the loop", "4096 f32", vec![0f32; n], |m, o| m::lift(&xs[..n], k, o));
    kernel!(rows, runs, "a loop around a tiny `@target` fn", "4096 f32", vec![0f32; n], |m, o| m::tiny_calls(&xs[..n], k, o));
    kernel!(rows, runs, "calls itself (pairwise sum)", "4096 f32", (), |m, _o| m::pairwise(&xs[..n]));
    kernel!(rows, runs, "`@verify`: dot", "4096 f32", (), |m, _o| m::dot_proved(&xs[..n], &xs[n..2 * n]));

    #[cfg(target_arch = "x86_64")]
    let avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let avx2 = false;
    println!("{{\"avx2\":{avx2},\"rows\":[{}]}}", rows.join(","));
}
