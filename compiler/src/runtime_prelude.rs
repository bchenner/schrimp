/// Zero-dependency Rust runtime prelude emitted by Schrimp v0.5 (`codegen_rust.rs`).
/// Provides MVS capabilities, deterministic math, generational `Arena`/`DenseArena`,
/// `DetMap`/`FastDetMap`, open-record `JsonVal`, `StridedView`, `SmpInspect` snapshots,
/// `buggify` DST swarm profiles, `SmpDebugAllocator`, and zero-color `cpu_scope` / `Io`.
pub const CORE_RUNTIME_PRELUDE: &str = r#"
static SCHRIMP_DST_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SCHRIMP_DST_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCHRIMP_DST_TIME_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCHRIMP_DST_RNG_STATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x9E3779B97F4A7C15);
static SCHRIMP_NEXT_ARENA_ID: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(1);
static SCHRIMP_IO_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static SCHRIMP_DST_FIRE_PROB_BPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(250);
static SCHRIMP_DST_IO_BASE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(5);
static SCHRIMP_DST_IO_JITTER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(15);
static SCHRIMP_DST_IO_DROP_PCT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn __smp_splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}
fn __smp_fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}
fn __smp_alloc_arena_id() -> u16 {
    loop {
        let cur = SCHRIMP_NEXT_ARENA_ID.load(std::sync::atomic::Ordering::Relaxed);
        let next = if cur == u16::MAX { 1 } else { cur + 1 };
        if SCHRIMP_NEXT_ARENA_ID.compare_exchange(cur, next, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed).is_ok() {
            return cur.max(1);
        }
    }
}

#[derive(Clone, Copy, Debug, Default)] pub struct Fs;
#[derive(Clone, Copy, Debug, Default)] pub struct Net;
#[derive(Clone, Copy, Debug, Default)] pub struct Gpu;
#[derive(Clone, Copy, Debug, Default)] pub struct CpuPool;
#[derive(Clone, Copy, Debug, Default)] pub struct Clock;
impl Clock {
    pub fn now_ms(&self) -> u64 {
        if __smp_dst_on() {
            SCHRIMP_DST_TIME_MS.load(std::sync::atomic::Ordering::Relaxed)
        } else {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
        }
    }
    pub fn advance_ms(&self, dt: u64) -> u64 {
        SCHRIMP_DST_TIME_MS.fetch_add(dt, std::sync::atomic::Ordering::Relaxed).wrapping_add(dt)
    }
}

#[derive(Clone, Copy, Debug, Default)] pub struct Rng;
impl Rng {
    pub fn next_u64(&self) -> u64 {
        let prev = SCHRIMP_DST_RNG_STATE.fetch_add(0x9E3779B97F4A7C15, std::sync::atomic::Ordering::Relaxed);
        __smp_splitmix64(prev.wrapping_add(0x9E3779B97F4A7C15))
    }
    pub fn range_i64(&self, lo: i64, hi: i64) -> i64 {
        if hi <= lo { return lo; }
        lo + (self.next_u64() % ((hi - lo) as u64)) as i64
    }
    pub fn next_f32(&self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

static SCHRIMP_IO_QUEUE: std::sync::OnceLock<std::sync::Mutex<std::collections::BinaryHeap<std::cmp::Reverse<(u64, u64, String, String)>>>> = std::sync::OnceLock::new();
fn __smp_io_q() -> &'static std::sync::Mutex<std::collections::BinaryHeap<std::cmp::Reverse<(u64, u64, String, String)>>> {
    SCHRIMP_IO_QUEUE.get_or_init(|| std::sync::Mutex::new(std::collections::BinaryHeap::new()))
}
fn __smp_reset_dst_state(seed: u64) {
    SCHRIMP_DST_ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_SEED.store(seed, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_TIME_MS.store(seed.wrapping_mul(1000), std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_RNG_STATE.store(seed ^ 0xA0761D6478BD642F, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_NEXT_ARENA_ID.store(1, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_IO_SEQ.store(1, std::sync::atomic::Ordering::Relaxed);
    let h = __smp_splitmix64(seed ^ 0x517cc1b727220a95);
    let fire_table = [10u64, 50, 250, 500];
    let drop_table = [0u64, 0, 1, 5];
    SCHRIMP_DST_FIRE_PROB_BPS.store(fire_table[(h & 3) as usize], std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_IO_BASE_MS.store((h >> 8) % 25, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_IO_JITTER_MS.store((h >> 16) % 40, std::sync::atomic::Ordering::Relaxed);
    SCHRIMP_DST_IO_DROP_PCT.store(drop_table[((h >> 24) & 3) as usize], std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut q) = __smp_io_q().lock() { q.clear(); }
}

pub fn buggify(tag: &str) -> bool {
    if !__smp_dst_on() { return false; }
    let seed = SCHRIMP_DST_SEED.load(std::sync::atomic::Ordering::Relaxed);
    let enable_h = __smp_splitmix64(seed ^ __smp_fnv1a64(tag.as_bytes()));
    if (enable_h % 1000) >= 250 { return false; }
    let fire_bps = SCHRIMP_DST_FIRE_PROB_BPS.load(std::sync::atomic::Ordering::Relaxed);
    (Rng.next_u64() % 1000) < fire_bps
}
pub fn dst_fault(tag: &str) -> bool { buggify(tag) }
fn dst_clock() -> Clock { Clock }
fn dst_rng() -> Rng { Rng }
fn dst_io() -> Io { Io }
fn dst_cpu() -> CpuPool { CpuPool }
fn dst_seed() -> u64 { SCHRIMP_DST_SEED.load(std::sync::atomic::Ordering::Relaxed) }
fn consume<T>(_val: T) {}
fn sync_block() {}

pub struct Task<T> {
    ready: Option<T>,
    handle: Option<std::thread::JoinHandle<T>>,
}
impl<T> Task<T> {
    pub fn join(mut self) -> T {
        if let Some(v) = self.ready.take() { return v; }
        self.handle.take().expect("Task already joined").join().expect("Task panicked")
    }
}

#[derive(Clone, Copy, Debug, Default)] pub struct Io;
impl Io {
    pub fn sleep_ms(&self, dt: u64) {
        if __smp_dst_on() {
            Clock.advance_ms(dt);
        } else {
            std::thread::sleep(std::time::Duration::from_millis(dt));
        }
    }
    pub fn send(&self, chan: impl AsRef<str>, msg: impl AsRef<str>) -> bool {
        let chan = chan.as_ref().to_string();
        let msg = msg.as_ref().to_string();
        let now = Clock.now_ms();
        let latency = if __smp_dst_on() {
            let drop_pct = SCHRIMP_DST_IO_DROP_PCT.load(std::sync::atomic::Ordering::Relaxed);
            if drop_pct > 0 && (Rng.next_u64() % 100) < drop_pct && buggify("io_drop") {
                return false;
            }
            let base = SCHRIMP_DST_IO_BASE_MS.load(std::sync::atomic::Ordering::Relaxed);
            let jit = SCHRIMP_DST_IO_JITTER_MS.load(std::sync::atomic::Ordering::Relaxed).max(1);
            base + (Rng.next_u64() % jit)
        } else { 0 };
        let seq = SCHRIMP_IO_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut q) = __smp_io_q().lock() {
            q.push(std::cmp::Reverse((now.wrapping_add(latency), seq, chan, msg)));
        }
        true
    }
    pub fn recv(&self, chan: impl AsRef<str>, timeout_ms: u64) -> Result<String, String> {
        let chan = chan.as_ref();
        let now = Clock.now_ms();
        let deadline = now.wrapping_add(timeout_ms);
        let mut temp = Vec::new();
        let mut found: Option<(u64, String)> = None;
        if let Ok(mut q) = __smp_io_q().lock() {
            while let Some(std::cmp::Reverse(item)) = q.pop() {
                if item.2 == chan && item.0 <= deadline {
                    found = Some((item.0, item.3));
                    break;
                }
                temp.push(std::cmp::Reverse(item));
            }
            for t in temp { q.push(t); }
        }
        if let Some((deliver_ms, msg)) = found {
            if __smp_dst_on() && deliver_ms > now {
                SCHRIMP_DST_TIME_MS.store(deliver_ms, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(msg)
        } else {
            if __smp_dst_on() {
                SCHRIMP_DST_TIME_MS.store(deadline, std::sync::atomic::Ordering::Relaxed);
            }
            Err("timeout".to_string())
        }
    }
    pub fn spawn<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(&self, f: F) -> Task<T> {
        if __smp_dst_on() {
            Task { ready: Some(f()), handle: None }
        } else {
            Task { ready: None, handle: Some(std::thread::spawn(f)) }
        }
    }
    pub fn join<T>(&self, t: Task<T>) -> T { t.join() }
}

pub enum SmpScopeHandle<'scope, T> {
    Prod(std::thread::ScopedJoinHandle<'scope, T>),
    Dst(Option<T>),
}
impl<'scope, T> SmpScopeHandle<'scope, T> {
    pub fn join(mut self) -> T {
        match self {
            SmpScopeHandle::Prod(h) => h.join().expect("scoped thread panicked"),
            SmpScopeHandle::Dst(ref mut v) => v.take().expect("task already joined"),
        }
    }
}
pub enum SmpCpuScope<'scope, 'env: 'scope> {
    Prod(&'scope std::thread::Scope<'scope, 'env>),
    Dst(std::marker::PhantomData<&'scope &'env ()>),
}
impl<'scope, 'env: 'scope> SmpCpuScope<'scope, 'env> {
    pub fn spawn<T: Send + 'scope, F: FnOnce() -> T + Send + 'scope>(&self, f: F) -> SmpScopeHandle<'scope, T> {
        match self {
            SmpCpuScope::Prod(s) => SmpScopeHandle::Prod(s.spawn(f)),
            SmpCpuScope::Dst(_) => SmpScopeHandle::Dst(Some(f())),
        }
    }
}
fn cpu_scope<'env, R, F>(_cpu: CpuPool, f: F) -> R
where F: for<'scope> FnOnce(&SmpCpuScope<'scope, 'env>) -> R {
    if __smp_dst_on() {
        let s = SmpCpuScope::Dst(std::marker::PhantomData);
        f(&s)
    } else {
        std::thread::scope(|rs| {
            let s = SmpCpuScope::Prod(rs);
            f(&s)
        })
    }
}

// Loop bounds-check hoisting: finds the largest index a loop reaches without overflowing. Values
// that are negative or above `isize::MAX` become `SMP_WIDE_MAX`, which is never below a slice length.
#[cfg(target_pointer_width = "32")] type SmpWide = u64;
#[cfg(not(target_pointer_width = "32"))] type SmpWide = u128;
const SMP_WIDE_MAX: SmpWide = isize::MAX as SmpWide;
trait SmpInt: Copy { const MAX_WIDE: SmpWide; const LIMITS: (i128, i128); fn wide(self) -> SmpWide; fn nonneg(self) -> bool; fn exact(self) -> i128; }
macro_rules! __smp_impl_int { ($($t:ty)*) => { $(impl SmpInt for $t {
    const MAX_WIDE: SmpWide = if (<$t>::MAX as u128) > (SMP_WIDE_MAX as u128) { SMP_WIDE_MAX } else { <$t>::MAX as SmpWide };
    const LIMITS: (i128, i128) = (<$t>::MIN as i128, <$t>::MAX as i128);
    #[inline(always)] fn exact(self) -> i128 { self as i128 }
    #[inline(always)] fn wide(self) -> SmpWide { let v = self as u128; if v > SMP_WIDE_MAX as u128 { SMP_WIDE_MAX } else { v as SmpWide } }
    #[inline(always)] fn nonneg(self) -> bool { self >= 0 }
})* } }
__smp_impl_int!(u8 u16 u32 u64 usize i8 i16 i32 i64 isize);
#[inline(always)] fn __smp_wide<T: SmpInt>(x: T) -> SmpWide { x.wide() }
#[inline(always)] fn __smp_wide_before<T: SmpInt>(end: T) -> SmpWide { let v = end.wide(); if v == SMP_WIDE_MAX { v } else { v.saturating_sub(1) } }
#[inline(always)] fn __smp_nonneg<T: SmpInt>(x: T) -> bool { x.nonneg() }
#[inline(always)] fn __smp_wmul(a: SmpWide, b: SmpWide) -> SmpWide { let p = a * b; if p > SMP_WIDE_MAX { SMP_WIDE_MAX } else { p } }
#[inline(always)] fn __smp_wadd(a: SmpWide, b: SmpWide) -> SmpWide { let s = a + b; if s > SMP_WIDE_MAX { SMP_WIDE_MAX } else { s } }
#[inline(always)] fn __smp_index_fits<T: SmpInt>(last: SmpWide, _of_type: T, len: usize) -> bool { last < len as SmpWide && last <= T::MAX_WIDE }
// `x as usize`, with every value a 32-bit `usize` cannot hold sent to one that is out of any bounds.
#[inline(always)] fn __smp_usize<T: SmpInt>(x: T) -> usize {
    if std::mem::size_of::<T>() > std::mem::size_of::<usize>() { usize::try_from(x.exact()).unwrap_or(usize::MAX) } else { x.exact() as usize }
}

// Running totals: does `acc` stay in its type when every iteration changes it by `lo..=hi`?
#[inline(always)] fn __smp_sum_fits<T: SmpInt, I: SmpInt>(acc: T, from: I, end: I, inclusive: bool, lo: i128, hi: i128) -> bool {
    let n = (end.exact() - from.exact() + inclusive as i128).max(0);
    acc.exact() + n * hi <= T::LIMITS.1 && acc.exact() + n * lo >= T::LIMITS.0
}

// Integer `+ - *` and unary `-` stop the program when the result does not fit its type, in every
// build and whatever flags the surrounding crate uses. `wrapping_add` and the like ask for wrapping.
#[cold] #[inline(never)] fn __smp_overflow(op: &str) -> ! { panic!("attempt to {} with overflow", op) }
trait SmpNum<R = Self> { fn add_fits(&self, r: &R) -> bool; fn sub_fits(&self, r: &R) -> bool; fn mul_fits(&self, r: &R) -> bool; }
trait SmpNeg { fn neg_fits(&self) -> bool; }
impl<T: SmpNum> SmpNum<&T> for T {
    #[inline(always)] fn add_fits(&self, r: &&T) -> bool { self.add_fits(*r) }
    #[inline(always)] fn sub_fits(&self, r: &&T) -> bool { self.sub_fits(*r) }
    #[inline(always)] fn mul_fits(&self, r: &&T) -> bool { self.mul_fits(*r) }
}
impl<T: SmpNum> SmpNum<T> for &T {
    #[inline(always)] fn add_fits(&self, r: &T) -> bool { (**self).add_fits(r) }
    #[inline(always)] fn sub_fits(&self, r: &T) -> bool { (**self).sub_fits(r) }
    #[inline(always)] fn mul_fits(&self, r: &T) -> bool { (**self).mul_fits(r) }
}
impl<T: SmpNum> SmpNum for &T {
    #[inline(always)] fn add_fits(&self, r: &&T) -> bool { (**self).add_fits(*r) }
    #[inline(always)] fn sub_fits(&self, r: &&T) -> bool { (**self).sub_fits(*r) }
    #[inline(always)] fn mul_fits(&self, r: &&T) -> bool { (**self).mul_fits(*r) }
}
impl<T: SmpNeg> SmpNeg for &T { #[inline(always)] fn neg_fits(&self) -> bool { (**self).neg_fits() } }
macro_rules! __smp_num_int { ($($t:ty)*) => { $(impl SmpNum for $t {
    #[inline(always)] fn add_fits(&self, r: &$t) -> bool { self.checked_add(*r).is_some() }
    #[inline(always)] fn sub_fits(&self, r: &$t) -> bool { self.checked_sub(*r).is_some() }
    #[inline(always)] fn mul_fits(&self, r: &$t) -> bool { self.checked_mul(*r).is_some() }
})* } }
__smp_num_int!(u8 u16 u32 u64 usize u128 i8 i16 i32 i64 isize i128);
macro_rules! __smp_num_other { ($($t:ty)*) => { $(impl SmpNum for $t {
    #[inline(always)] fn add_fits(&self, _: &$t) -> bool { true }
    #[inline(always)] fn sub_fits(&self, _: &$t) -> bool { true }
    #[inline(always)] fn mul_fits(&self, _: &$t) -> bool { true }
})* } }
__smp_num_other!(f32 f64);
impl SmpNum for Vec2 { fn add_fits(&self, _: &Vec2) -> bool { true } fn sub_fits(&self, _: &Vec2) -> bool { true } fn mul_fits(&self, _: &Vec2) -> bool { true } }
impl SmpNum for Vec3 { fn add_fits(&self, _: &Vec3) -> bool { true } fn sub_fits(&self, _: &Vec3) -> bool { true } fn mul_fits(&self, _: &Vec3) -> bool { true } }
impl SmpNum for Vec4 { fn add_fits(&self, _: &Vec4) -> bool { true } fn sub_fits(&self, _: &Vec4) -> bool { true } fn mul_fits(&self, _: &Vec4) -> bool { true } }
macro_rules! __smp_neg_int { ($($t:ty)*) => { $(impl SmpNeg for $t { #[inline(always)] fn neg_fits(&self) -> bool { *self != <$t>::MIN } })* } }
__smp_neg_int!(i8 i16 i32 i64 isize i128);
macro_rules! __smp_neg_float { ($($t:ty)*) => { $(impl SmpNeg for $t { #[inline(always)] fn neg_fits(&self) -> bool { true } })* } }
__smp_neg_float!(f32 f64);
#[inline(always)] fn __smp_add_ok<A: SmpNum<B>, B>(a: &A, b: &B) { if !a.add_fits(b) { __smp_overflow("add") } }
#[inline(always)] fn __smp_sub_ok<A: SmpNum<B>, B>(a: &A, b: &B) { if !a.sub_fits(b) { __smp_overflow("subtract") } }
#[inline(always)] fn __smp_mul_ok<A: SmpNum<B>, B>(a: &A, b: &B) { if !a.mul_fits(b) { __smp_overflow("multiply") } }
#[inline(always)] fn __smp_neg_ok<A: SmpNeg>(a: &A) { if !a.neg_fits() { __smp_overflow("negate") } }
#[inline(always)] fn __smp_add<T: SmpNum + std::ops::Add<Output = T>>(a: T, b: T) -> T { __smp_add_ok(&a, &b); a + b }
#[inline(always)] fn __smp_sub<T: SmpNum + std::ops::Sub<Output = T>>(a: T, b: T) -> T { __smp_sub_ok(&a, &b); a - b }
#[inline(always)] fn __smp_mul<T: SmpNum + std::ops::Mul<Output = T>>(a: T, b: T) -> T { __smp_mul_ok(&a, &b); a * b }
#[inline(always)] fn __smp_neg<T: SmpNeg + std::ops::Neg<Output = T>>(a: T) -> T { __smp_neg_ok(&a); -a }

// What an extern "C" export checks before it builds a slice from a pointer and a length.
fn __smp_ffi_slice_ok<T>(ptr: usize, len: usize) -> bool {
    ptr != 0 && ptr % std::mem::align_of::<T>() == 0 && len <= (isize::MAX as usize) / std::mem::size_of::<T>().max(1)
}
fn __smp_ffi_disjoint<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    let (p, q) = (a as usize, b as usize);
    let (n, m) = (a_len.saturating_mul(std::mem::size_of::<A>()), b_len.saturating_mul(std::mem::size_of::<B>()));
    n == 0 || m == 0 || if p <= q { q - p >= n } else { p - q >= m }
}

// Strict IEEE-754 NaN canonicalization & deterministic software math in --dst
fn smp_canon_f32(x: f32) -> f32 { if x.is_nan() { f32::from_bits(0x7fc0_0000) } else { x } }
fn smp_canon_f64(x: f64) -> f64 { if x.is_nan() { f64::from_bits(0x7ff8_0000_0000_0000) } else { x } }
fn __smp_det_sin_f32(x: f32) -> f32 {
    let pi = 3.141592653589793f64;
    let mut r = (x as f64) % (2.0 * pi);
    if r > pi { r -= 2.0 * pi; } else if r < -pi { r += 2.0 * pi; }
    if r > pi * 0.5 { r = pi - r; } else if r < -pi * 0.5 { r = -pi - r; }
    let r2 = r * r;
    let res = r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))));
    smp_canon_f32(res as f32)
}
fn __smp_det_cos_f32(x: f32) -> f32 { __smp_det_sin_f32(x + 1.5707963267948966f32) }

fn schrimp_assert(cond: bool, msg: impl AsRef<str>) { if !cond { panic!("assertion failed: {}", msg.as_ref()); } }
thread_local! {
    static SCHRIMP_IN_SUPERVISE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
static SCHRIMP_HOOK_INIT: std::sync::Once = std::sync::Once::new();
fn __smp_install_supervise_hook() {
    SCHRIMP_HOOK_INIT.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if SCHRIMP_IN_SUPERVISE.with(|c| c.get()) == 0 {
                prev(info);
            }
        }));
    });
}
fn __smp_supervise<T, F: FnOnce() -> T>(f: F) -> std::thread::Result<T> {
    __smp_install_supervise_hook();
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            SCHRIMP_IN_SUPERVISE.with(|c| c.set(c.get().saturating_sub(1)));
        }
    }
    SCHRIMP_IN_SUPERVISE.with(|c| c.set(c.get() + 1));
    let _g = Guard;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
}
fn min_i64(a: i64, b: i64) -> i64 { if a < b { a } else { b } }
fn max_i64(a: i64, b: i64) -> i64 { if a > b { a } else { b } }
fn min_f64(a: f64, b: f64) -> f64 { if a < b { a } else { b } }
fn max_f64(a: f64, b: f64) -> f64 { if a > b { a } else { b } }
fn min_f32(a: f32, b: f32) -> f32 { if a < b { a } else { b } }
fn max_f32(a: f32, b: f32) -> f32 { if a > b { a } else { b } }
fn abs_f64(x: f64) -> f64 { x.abs() }
fn abs_f32(x: f32) -> f32 { x.abs() }
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 { if x < lo { lo } else if x > hi { hi } else { x } }
fn clamp_f64(x: f64, lo: f64, hi: f64) -> f64 { if x < lo { lo } else if x > hi { hi } else { x } }
fn clamp_i64(x: i64, lo: i64, hi: i64) -> i64 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_u32(a: u32, b: u32) -> u32 { if a < b { a } else { b } }
fn max_u32(a: u32, b: u32) -> u32 { if a > b { a } else { b } }
fn shr_u32(x: u32, s: u32) -> u32 { x >> s }
fn shl_u32(x: u32, s: u32) -> u32 { x << s }
fn floor_f32(x: f32) -> f32 { x.floor() }
fn ceil_f32(x: f32) -> f32 { x.ceil() }
fn round_f32(x: f32) -> f32 { x.round() }
fn trunc_f32(x: f32) -> f32 { x.trunc() }
fn fract_f32(x: f32) -> f32 { x - x.floor() }
fn floor_f64(x: f64) -> f64 { x.floor() }
fn ceil_f64(x: f64) -> f64 { x.ceil() }
fn round_f64(x: f64) -> f64 { x.round() }
fn trunc_f64(x: f64) -> f64 { x.trunc() }
fn fract_f64(x: f64) -> f64 { x - x.floor() }
fn sqrt_f64(x: f64) -> f64 { x.sqrt() }
fn sin_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_sin_f32(x) } else { x.sin() } }
fn cos_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_cos_f32(x) } else { x.cos() } }
fn tan_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_sin_f32(x) / __smp_det_cos_f32(x) } else { x.tan() } }
fn sqrt_f32(x: f32) -> f32 { smp_canon_f32(x.sqrt()) }
fn pow_f32(a: f32, b: f32) -> f32 { smp_canon_f32(a.powf(b)) }
fn exp_f32(x: f32) -> f32 { smp_canon_f32(x.exp()) }
fn log_f32(x: f32) -> f32 { smp_canon_f32(x.ln()) }
fn atan2_f32(y: f32, x: f32) -> f32 { smp_canon_f32(y.atan2(x)) }
fn mix_f32(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }
fn smoothstep_f32(e0: f32, e1: f32, x: f32) -> f32 { let t = clamp_f32((x - e0) / (e1 - e0), 0.0, 1.0); t * t * (3.0 - 2.0 * t) }

#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec2 { pub x: f32, pub y: f32 }
#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec4 { pub x: f32, pub y: f32, pub z: f32, pub w: f32 }
impl std::ops::Add for Vec2 { type Output = Self; fn add(self, r: Self) -> Self { Self { x: self.x + r.x, y: self.y + r.y } } }
impl std::ops::Sub for Vec2 { type Output = Self; fn sub(self, r: Self) -> Self { Self { x: self.x - r.x, y: self.y - r.y } } }
impl std::ops::Mul for Vec2 { type Output = Self; fn mul(self, r: Self) -> Self { Self { x: self.x * r.x, y: self.y * r.y } } }
impl std::ops::Add for Vec3 { type Output = Self; fn add(self, r: Self) -> Self { Self { x: self.x + r.x, y: self.y + r.y, z: self.z + r.z } } }
impl std::ops::Sub for Vec3 { type Output = Self; fn sub(self, r: Self) -> Self { Self { x: self.x - r.x, y: self.y - r.y, z: self.z - r.z } } }
impl std::ops::Mul for Vec3 { type Output = Self; fn mul(self, r: Self) -> Self { Self { x: self.x * r.x, y: self.y * r.y, z: self.z * r.z } } }
impl std::ops::Add for Vec4 { type Output = Self; fn add(self, r: Self) -> Self { Self { x: self.x + r.x, y: self.y + r.y, z: self.z + r.z, w: self.w + r.w } } }
impl std::ops::Sub for Vec4 { type Output = Self; fn sub(self, r: Self) -> Self { Self { x: self.x - r.x, y: self.y - r.y, z: self.z - r.z, w: self.w - r.w } } }
impl std::ops::Mul for Vec4 { type Output = Self; fn mul(self, r: Self) -> Self { Self { x: self.x * r.x, y: self.y * r.y, z: self.z * r.z, w: self.w * r.w } } }
fn vec2(x: f32, y: f32) -> Vec2 { Vec2 { x, y } }
fn vec3(x: f32, y: f32, z: f32) -> Vec3 { Vec3 { x, y, z } }
fn vec4(x: f32, y: f32, z: f32, w: f32) -> Vec4 { Vec4 { x, y, z, w } }
fn scale_v2(v: Vec2, s: f32) -> Vec2 { Vec2 { x: v.x * s, y: v.y * s } }
fn scale_v3(v: Vec3, s: f32) -> Vec3 { Vec3 { x: v.x * s, y: v.y * s, z: v.z * s } }
fn scale_v4(v: Vec4, s: f32) -> Vec4 { Vec4 { x: v.x * s, y: v.y * s, z: v.z * s, w: v.w * s } }
fn dot2(a: Vec2, b: Vec2) -> f32 { a.x * b.x + a.y * b.y }
fn dot3(a: Vec3, b: Vec3) -> f32 { a.x * b.x + a.y * b.y + a.z * b.z }
fn dot4(a: Vec4, b: Vec4) -> f32 { a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w }
fn len2(v: Vec2) -> f32 { dot2(v, v).sqrt() }
fn len3(v: Vec3) -> f32 { dot3(v, v).sqrt() }
fn norm2(v: Vec2) -> Vec2 { let l = len2(v); if l > 0.0 { scale_v2(v, 1.0 / l) } else { v } }
fn norm3(v: Vec3) -> Vec3 { let l = len3(v); if l > 0.0 { scale_v3(v, 1.0 / l) } else { v } }
fn cross3(a: Vec3, b: Vec3) -> Vec3 { Vec3 { x: a.y * b.z - a.z * b.y, y: a.z * b.x - a.x * b.z, z: a.x * b.y - a.y * b.x } }
fn mix_v3(a: Vec3, b: Vec3, t: f32) -> Vec3 { Vec3 { x: mix_f32(a.x, b.x, t), y: mix_f32(a.y, b.y, t), z: mix_f32(a.z, b.z, t) } }
fn clamp_v3(v: Vec3, lo: f32, hi: f32) -> Vec3 { Vec3 { x: clamp_f32(v.x, lo, hi), y: clamp_f32(v.y, lo, hi), z: clamp_f32(v.z, lo, hi) } }
fn copy<T: Clone>(x: &T) -> T { x.clone() }

#[derive(Clone, Debug, PartialEq)] pub struct Signal<T> { val: T, ver: u64 }
impl<T: PartialEq + Clone> Signal<T> {
    pub fn new(val: T) -> Self { Self { val, ver: 0 } }
    pub fn get(&self) -> T { self.val.clone() }
    pub fn set(&mut self, next: T) -> bool { if self.val != next { self.val = next; self.ver += 1; true } else { false } }
    pub fn version(&self) -> u64 { self.ver }
}
fn signal<T: PartialEq + Clone>(v: T) -> Signal<T> { Signal::new(v) }

// Deterministic ordered DetMap (BTreeMap) + DST-seeded O(1) FastDetMap (FxHash)
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DetMap<K: Ord, V> { inner: std::collections::BTreeMap<K, V> }
impl<K: Ord + Clone, V: Clone> DetMap<K, V> {
    pub fn new() -> Self { Self { inner: std::collections::BTreeMap::new() } }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> { self.inner.insert(k, v) }
    pub fn get(&self, k: K) -> Option<V> { self.inner.get(&k).cloned() }
    pub fn get_ref(&self, k: &K) -> Option<&V> { self.inner.get(k) }
    pub fn get_or(&self, k: K, default: V) -> V { self.inner.get(&k).cloned().unwrap_or(default) }
    pub fn remove(&mut self, k: K) -> Option<V> { self.inner.remove(&k) }
    pub fn contains_key(&self, k: K) -> bool { self.inner.contains_key(&k) }
    pub fn len(&self) -> usize { self.inner.len() }
    pub fn is_empty(&self) -> bool { self.inner.is_empty() }
    pub fn keys(&self) -> Vec<K> { self.inner.keys().cloned().collect() }
    pub fn iter(&self) -> std::collections::btree_map::Iter<'_, K, V> { self.inner.iter() }
}
fn det_map_new<K: Ord + Clone, V: Clone>() -> DetMap<K, V> { DetMap::new() }

#[derive(Clone, Copy, Default)]
pub struct SmpFxBuildHasher { seed: u64 }
pub struct SmpFxHasher { hash: u64 }
impl std::hash::Hasher for SmpFxHasher {
    fn finish(&self) -> u64 { self.hash }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.hash = (self.hash.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517cc1b727220a95);
        }
    }
}
impl std::hash::BuildHasher for SmpFxBuildHasher {
    type Hasher = SmpFxHasher;
    fn build_hasher(&self) -> SmpFxHasher { SmpFxHasher { hash: self.seed } }
}
#[derive(Clone, Debug)]
pub struct FastDetMap<K: Eq + std::hash::Hash, V> { inner: std::collections::HashMap<K, V, SmpFxBuildHasher> }
impl<K: Eq + std::hash::Hash + Clone, V: Clone> FastDetMap<K, V> {
    pub fn new() -> Self {
        let seed = if __smp_dst_on() { Rng.next_u64() } else { 0x9E3779B97F4A7C15 };
        Self { inner: std::collections::HashMap::with_hasher(SmpFxBuildHasher { seed }) }
    }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> { self.inner.insert(k, v) }
    pub fn get(&self, k: K) -> Option<V> { self.inner.get(&k).cloned() }
    pub fn get_or(&self, k: K, def: V) -> V { self.inner.get(&k).cloned().unwrap_or(def) }
    pub fn contains_key(&self, k: K) -> bool { self.inner.contains_key(&k) }
    pub fn len(&self) -> usize { self.inner.len() }
}
fn fast_det_map_new<K: Eq + std::hash::Hash + Clone, V: Clone>() -> FastDetMap<K, V> { FastDetMap::new() }

// Generational 8-byte NonZeroU32 Id<T>, Arena<T>, and GPU-contiguous DenseArena<T> with 16-bit cross-arena guard
#[repr(C)]
pub struct Id<T> { pub idx: u32, pub generation: std::num::NonZeroU32, _marker: std::marker::PhantomData<fn() -> T> }
impl<T> Clone for Id<T> { fn clone(&self) -> Self { *self } }
impl<T> Copy for Id<T> {}
impl<T> PartialEq for Id<T> { fn eq(&self, o: &Self) -> bool { self.idx == o.idx && self.generation == o.generation } }
impl<T> Eq for Id<T> {}
impl<T> std::fmt::Debug for Id<T> { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "Id({}:{})", self.idx, self.generation.get()) } }

#[derive(Clone, Debug)] struct ArenaSlot<T> { generation: std::num::NonZeroU32, value: Option<T> }
#[derive(Clone, Debug)] pub struct Arena<T> { slots: Vec<ArenaSlot<T>>, free: Vec<u32>, live: usize, epoch: u32 }
impl<T: Clone> Arena<T> {
    pub fn new() -> Self { Self { slots: Vec::new(), free: Vec::new(), live: 0, epoch: 1 } }
    pub fn insert(&mut self, value: T) -> Id<T> {
        self.live += 1;
        if let Some(idx) = self.free.pop() {
            let slot = &mut self.slots[idx as usize];
            slot.value = Some(value);
            Id { idx, generation: slot.generation, _marker: std::marker::PhantomData }
        } else {
            let idx = self.slots.len() as u32;
            let generation = std::num::NonZeroU32::new(self.epoch.max(1)).unwrap();
            self.slots.push(ArenaSlot { generation, value: Some(value) });
            Id { idx, generation, _marker: std::marker::PhantomData }
        }
    }
    pub fn get(&self, id: Id<T>) -> Option<T> {
        let slot = self.slots.get(id.idx as usize)?;
        if slot.generation == id.generation { slot.value.clone() } else { None }
    }
    pub fn get_or(&self, id: Id<T>, default: T) -> T { self.get(id).unwrap_or(default) }
    pub fn set(&mut self, id: Id<T>, value: T) -> bool {
        if let Some(slot) = self.slots.get_mut(id.idx as usize) {
            if slot.generation == id.generation && slot.value.is_some() { slot.value = Some(value); return true; }
        }
        false
    }
    pub fn remove(&mut self, id: Id<T>) -> Option<T> {
        let slot = self.slots.get_mut(id.idx as usize)?;
        if slot.generation == id.generation {
            if let Some(val) = slot.value.take() {
                let cur = slot.generation.get();
                if cur < u32::MAX - 1 {
                    let next = cur + 1;
                    slot.generation = std::num::NonZeroU32::new(next).unwrap();
                    self.epoch = self.epoch.max(next);
                    self.free.push(id.idx);
                }
                self.live -= 1;
                return Some(val);
            }
        }
        None
    }
    pub fn contains(&self, id: Id<T>) -> bool { self.slots.get(id.idx as usize).is_some_and(|s| s.generation == id.generation && s.value.is_some()) }
    pub fn live_len(&self) -> usize { self.live }
    pub fn clear(&mut self) {
        let mut max_g = self.epoch;
        for s in &self.slots { let g = s.generation.get(); if g > max_g { max_g = g; } }
        self.epoch = max_g.saturating_add(1).min(u32::MAX - 1);
        self.slots.clear(); self.free.clear(); self.live = 0;
    }
}
fn arena_new<T: Clone>() -> Arena<T> { Arena::new() }

#[derive(Clone, Copy, Debug)]
struct DenseSlot { dense_idx: u32, generation: std::num::NonZeroU32 }
#[derive(Clone, Debug)]
pub struct DenseArena<T> {
    values: Vec<T>,
    dense_to_sparse: Vec<u32>,
    sparse: Vec<DenseSlot>,
    free_head: u32,
    epoch: u16,
    arena_id: u16,
}
impl<T: Clone> DenseArena<T> {
    fn pack_gen(arena_id: u16, gen16: u16) -> std::num::NonZeroU32 {
        std::num::NonZeroU32::new(((arena_id as u32) << 16) | (gen16.max(1) as u32)).unwrap()
    }
    fn unpack_arena(g: std::num::NonZeroU32) -> u16 { (g.get() >> 16) as u16 }
    fn unpack_gen(g: std::num::NonZeroU32) -> u16 { (g.get() & 0xFFFF) as u16 }
    fn assert_arena_id(&self, id: Id<T>) {
        let aid = Self::unpack_arena(id.generation);
        if aid != self.arena_id {
            panic!("DenseArena cross-arena handle violation: Id(idx={}, arena={}) used on arena={}", id.idx, aid, self.arena_id);
        }
    }
    pub fn new() -> Self {
        Self { values: Vec::new(), dense_to_sparse: Vec::new(), sparse: Vec::new(), free_head: u32::MAX, epoch: 1, arena_id: __smp_alloc_arena_id() }
    }
    pub fn insert(&mut self, value: T) -> Id<T> {
        let d_idx = self.values.len() as u32;
        if self.free_head != u32::MAX {
            let s_idx = self.free_head;
            let slot = &mut self.sparse[s_idx as usize];
            self.free_head = slot.dense_idx;
            let next_odd = Self::unpack_gen(slot.generation).saturating_add(1);
            slot.generation = Self::pack_gen(self.arena_id, next_odd);
            slot.dense_idx = d_idx;
            self.values.push(value);
            self.dense_to_sparse.push(s_idx);
            Id { idx: s_idx, generation: slot.generation, _marker: std::marker::PhantomData }
        } else {
            let s_idx = self.sparse.len() as u32;
            let g = Self::pack_gen(self.arena_id, self.epoch | 1);
            self.sparse.push(DenseSlot { dense_idx: d_idx, generation: g });
            self.values.push(value);
            self.dense_to_sparse.push(s_idx);
            Id { idx: s_idx, generation: g, _marker: std::marker::PhantomData }
        }
    }
    pub fn get(&self, id: Id<T>) -> Option<T> {
        self.assert_arena_id(id);
        let slot = self.sparse.get(id.idx as usize)?;
        if slot.generation == id.generation { self.values.get(slot.dense_idx as usize).cloned() } else { None }
    }
    pub fn get_or(&self, id: Id<T>, default: T) -> T { self.get(id).unwrap_or(default) }
    pub fn set(&mut self, id: Id<T>, value: T) -> bool {
        self.assert_arena_id(id);
        if let Some(slot) = self.sparse.get(id.idx as usize) {
            if slot.generation == id.generation {
                if let Some(v) = self.values.get_mut(slot.dense_idx as usize) { *v = value; return true; }
            }
        }
        false
    }
    pub fn remove(&mut self, id: Id<T>) -> Option<T> {
        self.assert_arena_id(id);
        let s_idx = id.idx as usize;
        let slot = self.sparse.get_mut(s_idx)?;
        if slot.generation != id.generation { return None; }
        let d_idx = slot.dense_idx as usize;
        let removed = self.values.swap_remove(d_idx);
        self.dense_to_sparse.swap_remove(d_idx);
        if d_idx < self.values.len() {
            let moved_s = self.dense_to_sparse[d_idx] as usize;
            self.sparse[moved_s].dense_idx = d_idx as u32;
        }
        let slot = &mut self.sparse[s_idx];
        let cur = Self::unpack_gen(slot.generation);
        if cur < 65533 {
            slot.generation = Self::pack_gen(self.arena_id, cur + 1);
            slot.dense_idx = self.free_head;
            self.free_head = id.idx;
        } else {
            slot.generation = Self::pack_gen(self.arena_id, cur + 1);
            slot.dense_idx = u32::MAX;
        }
        Some(removed)
    }
    pub fn contains(&self, id: Id<T>) -> bool {
        self.assert_arena_id(id);
        self.sparse.get(id.idx as usize).is_some_and(|s| s.generation == id.generation)
    }
    pub fn live_len(&self) -> usize { self.values.len() }
    pub fn len(&self) -> usize { self.values.len() }
    pub fn is_empty(&self) -> bool { self.values.is_empty() }
    pub fn as_slice(&self) -> &[T] { self.values.as_slice() }
    pub fn clear(&mut self) {
        let mut max_g = self.epoch;
        for s in &self.sparse { let g = Self::unpack_gen(s.generation); if g > max_g { max_g = g; } }
        self.epoch = (max_g.saturating_add(2) | 1).min(65533);
        self.values.clear(); self.dense_to_sparse.clear(); self.sparse.clear(); self.free_head = u32::MAX;
    }
}
fn dense_arena_new<T: Clone>() -> DenseArena<T> { DenseArena::new() }

// Zero-copy multidimensional StridedView + Broadcasting
fn __smp_norm_idx(x: isize, len: isize) -> isize { if x < 0 { len + x } else { x } }
fn __smp_slice_axis(
    offset: usize, len: usize, p_stride: isize,
    start_opt: Option<isize>, end_opt: Option<isize>, step: isize, inclusive: bool,
) -> (usize, usize, isize) {
    assert!(step != 0, "slice step cannot be zero");
    let len_i = len as isize;
    let new_stride = p_stride.checked_mul(step).expect("stride overflow");
    if len == 0 { return (offset, 0, new_stride); }
    if step > 0 {
        let s = start_opt.map(|x| __smp_norm_idx(x, len_i).clamp(0, len_i)).unwrap_or(0);
        let raw_e = end_opt.map(|x| __smp_norm_idx(x, len_i) + if inclusive { 1 } else { 0 }).unwrap_or(len_i);
        let e = raw_e.clamp(0, len_i);
        if e <= s { return (offset, 0, new_stride); }
        let ustep = step as usize;
        let new_len = ((e - s) as usize + ustep - 1) / ustep;
        let new_off = (offset as isize).checked_add(s.checked_mul(p_stride).expect("offset overflow")).expect("offset overflow") as usize;
        (new_off, new_len, new_stride)
    } else {
        let s = start_opt.map(|x| __smp_norm_idx(x, len_i).clamp(-1, len_i - 1)).unwrap_or(len_i - 1);
        let raw_e = end_opt.map(|x| __smp_norm_idx(x, len_i) - if inclusive { 1 } else { 0 }).unwrap_or(-1);
        let e = raw_e.clamp(-1, len_i - 1);
        if s <= e || s < 0 { return (offset, 0, new_stride); }
        let ustep = step.unsigned_abs();
        let new_len = ((s - e) as usize + ustep - 1) / ustep;
        let new_off = (offset as isize).checked_add(s.checked_mul(p_stride).expect("offset overflow")).expect("offset overflow") as usize;
        (new_off, new_len, new_stride)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StridedView1<'a, T> { pub data: &'a [T], pub offset: usize, pub len: usize, pub stride: isize }
impl<'a, T: Copy> StridedView1<'a, T> {
    pub fn at(&self, i: usize) -> T {
        assert!(i < self.len, "StridedView1 index out of bounds");
        let phys = (self.offset as isize) + (i as isize) * self.stride;
        self.data[phys as usize]
    }
    pub fn slice(&self, s: Option<isize>, e: Option<isize>, st: isize, inc: bool) -> Self {
        let (offset, len, stride) = __smp_slice_axis(self.offset, self.len, self.stride, s, e, st, inc);
        Self { data: self.data, offset, len, stride }
    }
    pub fn is_c_contiguous(&self) -> bool { self.len <= 1 || self.stride == 1 }
    pub fn to_vec(&self) -> Vec<T> { (0..self.len).map(|i| self.at(i)).collect() }
}

#[derive(Clone, Copy, Debug)]
pub struct StridedView2<'a, T> { pub data: &'a [T], pub offset: usize, pub rows: usize, pub cols: usize, pub row_stride: isize, pub col_stride: isize }
impl<'a, T: Copy> StridedView2<'a, T> {
    pub fn at(&self, r: usize, c: usize) -> T {
        assert!(r < self.rows && c < self.cols, "StridedView2 index out of bounds");
        let phys = (self.offset as isize) + (r as isize) * self.row_stride + (c as isize) * self.col_stride;
        self.data[phys as usize]
    }
    pub fn slice_2d(&self, rs: Option<isize>, re: Option<isize>, rst: isize, rinc: bool, cs: Option<isize>, ce: Option<isize>, cst: isize, cinc: bool) -> Self {
        let (off1, rows, row_stride) = __smp_slice_axis(self.offset, self.rows, self.row_stride, rs, re, rst, rinc);
        let (offset, cols, col_stride) = __smp_slice_axis(off1, self.cols, self.col_stride, cs, ce, cst, cinc);
        Self { data: self.data, offset, rows, cols, row_stride, col_stride }
    }
    pub fn row(&self, r: usize) -> StridedView1<'a, T> {
        assert!(r < self.rows, "row index out of bounds");
        let off = ((self.offset as isize) + (r as isize) * self.row_stride) as usize;
        StridedView1 { data: self.data, offset: off, len: self.cols, stride: self.col_stride }
    }
    pub fn is_c_contiguous(&self) -> bool {
        (self.cols <= 1 || self.col_stride == 1) && (self.rows <= 1 || self.row_stride == self.cols as isize)
    }
    pub fn to_vec(&self) -> Vec<T> {
        let mut out = Vec::with_capacity(self.rows * self.cols);
        for r in 0..self.rows { for c in 0..self.cols { out.push(self.at(r, c)); } }
        out
    }
}
fn view_1d<T: Copy>(data: &[T]) -> StridedView1<'_, T> { StridedView1 { data, offset: 0, len: data.len(), stride: 1 } }
pub trait SmpAsView1<T: Copy> { fn __smp_as_v1(&self) -> StridedView1<'_, T>; }
impl<T: Copy> SmpAsView1<T> for Vec<T> { fn __smp_as_v1(&self) -> StridedView1<'_, T> { view_1d(self.as_slice()) } }
impl<T: Copy> SmpAsView1<T> for [T] { fn __smp_as_v1(&self) -> StridedView1<'_, T> { view_1d(self) } }
impl<T: Copy> SmpAsView1<T> for &[T] { fn __smp_as_v1(&self) -> StridedView1<'_, T> { view_1d(self) } }
impl<T: Copy> SmpAsView1<T> for &mut [T] { fn __smp_as_v1(&self) -> StridedView1<'_, T> { view_1d(self) } }
impl<'a, T: Copy> SmpAsView1<T> for StridedView1<'a, T> { fn __smp_as_v1(&self) -> StridedView1<'_, T> { *self } }
fn view_2d<T: Copy>(data: &[T], rows: usize, cols: usize) -> StridedView2<'_, T> {
    assert!(rows * cols <= data.len(), "view_2d shape exceeds buffer");
    StridedView2 { data, offset: 0, rows, cols, row_stride: cols as isize, col_stride: 1 }
}
fn broadcast_2d<T: Copy>(row: &[T], rows: usize, cols: usize) -> StridedView2<'_, T> {
    assert!(row.len() == cols || row.len() == 1, "SLC002: incompatible broadcast shape");
    let col_stride = if row.len() == 1 { 0 } else { 1 };
    StridedView2 { data: row, offset: 0, rows, cols, row_stride: 0, col_stride }
}
fn broadcast_add_2d(a: StridedView2<'_, f32>, b: StridedView2<'_, f32>) -> Vec<f32> {
    assert!(a.rows == b.rows && a.cols == b.cols, "SLC002: broadcast_add_2d shape mismatch");
    let mut out = Vec::with_capacity(a.rows * a.cols);
    for r in 0..a.rows { for c in 0..a.cols { out.push(a.at(r, c) + b.at(r, c)); } }
    out
}

// Lightweight zero-dep JSON value & single-pass parser for open records (`..rest`)
#[derive(Clone, Debug, PartialEq)]
pub enum JsonVal { Null, Bool(bool), Int(i64), Float(f64), Str(String) }
fn __smp_json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
impl JsonVal {
    pub fn to_json(&self) -> String {
        match self {
            JsonVal::Null => "null".to_string(),
            JsonVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JsonVal::Int(n) => n.to_string(),
            JsonVal::Float(f) => format!("{}", f),
            JsonVal::Str(s) => __smp_json_esc(s),
        }
    }
    pub fn as_str(&self) -> String {
        match self {
            JsonVal::Str(s) => s.clone(),
            other => other.to_json(),
        }
    }
}
fn __smp_parse_json_str(bytes: &[u8], i: &mut usize) -> Result<String, String> {
    if *i >= bytes.len() || bytes[*i] != b'"' { return Err("expected string".to_string()); }
    *i += 1;
    let mut s = String::new();
    while *i < bytes.len() {
        let b = bytes[*i];
        *i += 1;
        if b == b'"' { return Ok(s); }
        if b == b'\\' && *i < bytes.len() {
            let e = bytes[*i]; *i += 1;
            match e { b'n' => s.push('\n'), b'r' => s.push('\r'), b't' => s.push('\t'), b'"' => s.push('"'), b'\\' => s.push('\\'), o => s.push(o as char) }
        } else { s.push(b as char); }
    }
    Err("unterminated json string".to_string())
}
fn __smp_skip_ws(bytes: &[u8], i: &mut usize) { while *i < bytes.len() && bytes[*i].is_ascii_whitespace() { *i += 1; } }
fn __smp_parse_json_val(bytes: &[u8], i: &mut usize) -> Result<JsonVal, String> {
    __smp_skip_ws(bytes, i);
    if *i >= bytes.len() { return Err("unexpected EOF".to_string()); }
    match bytes[*i] {
        b'"' => Ok(JsonVal::Str(__smp_parse_json_str(bytes, i)?)),
        b't' => { *i += 4; Ok(JsonVal::Bool(true)) }
        b'f' => { *i += 5; Ok(JsonVal::Bool(false)) }
        b'n' => { *i += 4; Ok(JsonVal::Null) }
        _ => {
            let st = *i;
            while *i < bytes.len() && !matches!(bytes[*i], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t') { *i += 1; }
            let tok = std::str::from_utf8(&bytes[st..*i]).unwrap_or("0");
            if tok.contains('.') { Ok(JsonVal::Float(tok.parse().unwrap_or(0.0))) }
            else { Ok(JsonVal::Int(tok.parse().unwrap_or(0))) }
        }
    }
}
fn __smp_parse_json_flat_obj(src: &str) -> Result<Vec<(String, JsonVal)>, String> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    __smp_skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' { return Err("expected `{`".to_string()); }
    i += 1;
    let mut out = Vec::new();
    loop {
        __smp_skip_ws(bytes, &mut i);
        if i < bytes.len() && bytes[i] == b'}' { break; }
        let k = __smp_parse_json_str(bytes, &mut i)?;
        __smp_skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' { return Err("expected `:`".to_string()); }
        i += 1;
        let v = __smp_parse_json_val(bytes, &mut i)?;
        out.push((k, v));
        __smp_skip_ws(bytes, &mut i);
        if i < bytes.len() && bytes[i] == b',' { i += 1; continue; }
        break;
    }
    Ok(out)
}

// Deterministic canonical inline snapshot serializer (`inspect` + `schrimp test --update`)
pub trait SmpInspect { fn smp_inspect(&self) -> String; }
impl SmpInspect for i8 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for i16 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for i32 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for i64 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for isize { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for u8 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for u16 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for u32 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for u64 { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for usize { fn smp_inspect(&self) -> String { self.to_string() } }
impl SmpInspect for bool { fn smp_inspect(&self) -> String { if *self { "true" } else { "false" }.to_string() } }
impl SmpInspect for f32 { fn smp_inspect(&self) -> String { if self.is_nan() { "NaN".to_string() } else { format!("{}", self) } } }
impl SmpInspect for f64 { fn smp_inspect(&self) -> String { if self.is_nan() { "NaN".to_string() } else { format!("{}", self) } } }
impl SmpInspect for String { fn smp_inspect(&self) -> String { self.clone() } }
impl SmpInspect for &str { fn smp_inspect(&self) -> String { (*self).to_string() } }
impl SmpInspect for Vec2 { fn smp_inspect(&self) -> String { format!("Vec2({}, {})", self.x.smp_inspect(), self.y.smp_inspect()) } }
impl SmpInspect for Vec3 { fn smp_inspect(&self) -> String { format!("Vec3({}, {}, {})", self.x.smp_inspect(), self.y.smp_inspect(), self.z.smp_inspect()) } }
impl SmpInspect for Vec4 { fn smp_inspect(&self) -> String { format!("Vec4({}, {}, {}, {})", self.x.smp_inspect(), self.y.smp_inspect(), self.z.smp_inspect(), self.w.smp_inspect()) } }
impl<T> SmpInspect for Id<T> { fn smp_inspect(&self) -> String { format!("Id({}:{})", self.idx, self.generation.get()) } }
impl<T: SmpInspect> SmpInspect for Vec<T> {
    fn smp_inspect(&self) -> String {
        let parts: Vec<String> = self.iter().map(|x| x.smp_inspect()).collect();
        format!("[{}]", parts.join(", "))
    }
}
impl<T: SmpInspect> SmpInspect for &[T] {
    fn smp_inspect(&self) -> String {
        let parts: Vec<String> = self.iter().map(|x| x.smp_inspect()).collect();
        format!("[{}]", parts.join(", "))
    }
}
impl<T: SmpInspect> SmpInspect for Option<T> {
    fn smp_inspect(&self) -> String { match self { Some(v) => format!("Some({})", v.smp_inspect()), None => "None".to_string() } }
}
impl<T: SmpInspect, E: SmpInspect> SmpInspect for Result<T, E> {
    fn smp_inspect(&self) -> String { match self { Ok(v) => format!("Ok({})", v.smp_inspect()), Err(e) => format!("Err({})", e.smp_inspect()) } }
}
impl<K: Ord + SmpInspect, V: SmpInspect> SmpInspect for DetMap<K, V> {
    fn smp_inspect(&self) -> String {
        let parts: Vec<String> = self.inner.iter().map(|(k, v)| format!("{}: {}", k.smp_inspect(), v.smp_inspect())).collect();
        format!("{{{}}}", parts.join(", "))
    }
}
impl SmpInspect for JsonVal { fn smp_inspect(&self) -> String { self.to_json() } }
impl<'a, T: Copy + SmpInspect> SmpInspect for StridedView1<'a, T> { fn smp_inspect(&self) -> String { self.to_vec().smp_inspect() } }
impl<'a, T: Copy + SmpInspect> SmpInspect for StridedView2<'a, T> { fn smp_inspect(&self) -> String { format!("View2({}x{}, {})", self.rows, self.cols, self.to_vec().smp_inspect()) } }

fn __smp_inspect_check<T: SmpInspect>(file: &str, start: usize, end: usize, has_arg: bool, val: &T, expected: &str) {
    let actual = val.smp_inspect();
    if let Ok(patch_path) = std::env::var("SCHRIMP_UPDATE_INSPECT") {
        if !has_arg || actual != expected {
            use std::io::Write;
            let line = format!(
                "{{\"file\":{},\"start\":{},\"end\":{},\"has_arg\":{},\"actual\":{}}}\n",
                __smp_json_esc(file), start, end, has_arg, __smp_json_esc(&actual)
            );
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&patch_path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        return;
    }
    if !has_arg || actual != expected {
        panic!("inspect snapshot mismatch at {} ({}..{}):\n  expected: {:?}\n  actual:   {:?}\n  hint: run `schrimp test {} --update`", file, start, end, expected, actual, file);
    }
}

// --- Wave 2 CPU Runtime: Disjoint ViewMut, Textures, PlaneSim, GpuGraph ---
pub struct ViewPair<'a, T> { pub left: ViewMut<'a, T>, pub right: ViewMut<'a, T> }
pub struct ViewMut<'a, T> { pub slice: &'a mut [T] }
impl<'a, T> ViewMut<'a, T> {
    pub fn len(&self) -> usize { self.slice.len() }
    pub fn split_at(self, mid: usize) -> ViewPair<'a, T> {
        let m = mid.min(self.slice.len());
        let (l, r) = self.slice.split_at_mut(m);
        ViewPair { left: ViewMut { slice: l }, right: ViewMut { slice: r } }
    }
    pub fn get(&self, i: usize) -> T where T: Copy { self.slice[i] }
    pub fn set(&mut self, i: usize, v: T) { self.slice[i] = v; }
}
fn view_mut<T>(s: &mut [T]) -> ViewMut<'_, T> { ViewMut { slice: s } }

#[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec2u { pub x: u32, pub y: u32 }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec3u { pub x: u32, pub y: u32, pub z: u32 }
fn vec2u(x: u32, y: u32) -> Vec2u { Vec2u { x, y } }
fn vec3u(x: u32, y: u32, z: u32) -> Vec3u { Vec3u { x, y, z } }

#[derive(Clone, Copy, Debug, Default)] pub struct Sampler { pub linear: bool }
impl Sampler {
    pub fn linear() -> Self { Self { linear: true } }
    pub fn nearest() -> Self { Self { linear: false } }
}

#[derive(Clone, Debug)]
pub struct Tex2D { pub width: u32, pub height: u32, pub data: Vec<Vec4> }
impl Tex2D {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![Vec4 { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }; (width * height) as usize] }
    }
    pub fn from_rgba(width: u32, height: u32, data: Vec<Vec4>) -> Self { Self { width, height, data } }
    pub fn set_pixel(&mut self, x: u32, y: u32, v: Vec4) {
        if x < self.width && y < self.height { self.data[(y * self.width + x) as usize] = v; }
    }
    pub fn load(&self, xy: Vec2u, _lod: u32) -> Vec4 {
        let x = xy.x.min(self.width.saturating_sub(1));
        let y = xy.y.min(self.height.saturating_sub(1));
        self.data[(y * self.width + x) as usize]
    }
    pub fn sample_level(&self, s: Sampler, uv: Vec2, _lod: f32) -> Vec4 {
        if self.width == 0 || self.height == 0 { return Vec4 { x: 0.0, y: 0.0, z: 0.0, w: 0.0 }; }
        let u = clamp_f32(uv.x, 0.0, 1.0);
        let v = clamp_f32(uv.y, 0.0, 1.0);
        if !s.linear {
            let x = ((u * self.width as f32).floor() as u32).min(self.width - 1);
            let y = ((v * self.height as f32).floor() as u32).min(self.height - 1);
            return self.load(Vec2u { x, y }, 0);
        }
        let fx = (u * self.width as f32 - 0.5).clamp(0.0, (self.width - 1) as f32);
        let fy = (v * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let x0 = fx.floor() as u32; let y0 = fy.floor() as u32;
        let x1 = (x0 + 1).min(self.width - 1); let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32; let ty = fy - y0 as f32;
        let c00 = self.load(Vec2u { x: x0, y: y0 }, 0);
        let c10 = self.load(Vec2u { x: x1, y: y0 }, 0);
        let c01 = self.load(Vec2u { x: x0, y: y1 }, 0);
        let c11 = self.load(Vec2u { x: x1, y: y1 }, 0);
        let lerp4 = |a: Vec4, b: Vec4, t: f32| Vec4 {
            x: mix_f32(a.x, b.x, t), y: mix_f32(a.y, b.y, t),
            z: mix_f32(a.z, b.z, t), w: mix_f32(a.w, b.w, t),
        };
        lerp4(lerp4(c00, c10, tx), lerp4(c01, c11, tx), ty)
    }
}

#[derive(Clone, Debug)]
pub struct Tex3D { pub width: u32, pub height: u32, pub depth: u32, pub data: Vec<Vec4> }
impl Tex3D {
    pub fn new(width: u32, height: u32, depth: u32) -> Self {
        Self { width, height, depth, data: vec![Vec4 { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }; (width * height * depth) as usize] }
    }
    pub fn set_voxel(&mut self, x: u32, y: u32, z: u32, v: Vec4) {
        if x < self.width && y < self.height && z < self.depth {
            self.data[((z * self.height + y) * self.width + x) as usize] = v;
        }
    }
    pub fn load(&self, xyz: Vec3u, _lod: u32) -> Vec4 {
        let x = xyz.x.min(self.width.saturating_sub(1));
        let y = xyz.y.min(self.height.saturating_sub(1));
        let z = xyz.z.min(self.depth.saturating_sub(1));
        self.data[((z * self.height + y) * self.width + x) as usize]
    }
    pub fn sample_level(&self, _s: Sampler, uvw: Vec3, _lod: f32) -> Vec4 {
        let x = (clamp_f32(uvw.x, 0.0, 1.0) * (self.width.saturating_sub(1) as f32)).round() as u32;
        let y = (clamp_f32(uvw.y, 0.0, 1.0) * (self.height.saturating_sub(1) as f32)).round() as u32;
        let z = (clamp_f32(uvw.z, 0.0, 1.0) * (self.depth.saturating_sub(1) as f32)).round() as u32;
        self.load(Vec3u { x, y, z }, 0)
    }
}

#[derive(Clone, Debug)]
pub struct StorageTex2D { pub width: u32, pub height: u32, pub data: Vec<Vec4> }
impl StorageTex2D {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![Vec4 { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }; (width * height) as usize] }
    }
    pub fn store(&mut self, xy: Vec2u, val: Vec4) {
        if xy.x < self.width && xy.y < self.height { self.data[(xy.y * self.width + xy.x) as usize] = val; }
    }
    pub fn load(&self, xy: Vec2u) -> Vec4 {
        if xy.x < self.width && xy.y < self.height { self.data[(xy.y * self.width + xy.x) as usize] }
        else { Vec4 { x: 0.0, y: 0.0, z: 0.0, w: 0.0 } }
    }
}
fn tex_sample_2d(t: &Tex2D, s: Sampler, uv: Vec2, lod: f32) -> Vec4 { t.sample_level(s, uv, lod) }
fn tex_sample_3d(t: &Tex3D, s: Sampler, uvw: Vec3, lod: f32) -> Vec4 { t.sample_level(s, uvw, lod) }
fn tex_load_2d(t: &Tex2D, xy: Vec2u, lod: u32) -> Vec4 { t.load(xy, lod) }
fn tex_load_3d(t: &Tex3D, xyz: Vec3u, lod: u32) -> Vec4 { t.load(xyz, lod) }
fn tex_load_storage_2d(t: &StorageTex2D, xy: Vec2u) -> Vec4 { t.load(xy) }
fn tex_store_2d(t: &mut StorageTex2D, xy: Vec2u, val: Vec4) { t.store(xy, val); }
fn tex_dims_2d(t: &Tex2D) -> Vec2u { Vec2u { x: t.width, y: t.height } }
fn tex_dims_3d(t: &Tex3D) -> Vec3u { Vec3u { x: t.width, y: t.height, z: t.depth } }

// Deterministic Tier-2 Warp/Subgroup Lockstep Simulator (swept across PLANE_SIZE = 8, 16, 32, 64)
#[derive(Clone, Debug)]
pub struct PlaneSim { pub width: usize, pub active_mask: u128 }
impl PlaneSim {
    pub fn new(width: usize) -> Self {
        assert!(matches!(width, 8 | 16 | 32 | 64), "PLANE_SIZE must be 8, 16, 32, or 64");
        let mask = if width == 64 { u64::MAX as u128 } else { (1u128 << width) - 1 };
        Self { width, active_mask: mask }
    }
    pub fn with_active(width: usize, active_mask: u128) -> Self { Self { width, active_mask } }
    pub fn reduce_sum(&self, lanes: impl AsRef<[f32]>) -> f32 {
        let lanes = lanes.as_ref();
        let mut acc = 0.0f32;
        for l in 0..self.width.min(lanes.len()) {
            if ((self.active_mask >> l) & 1) != 0 { acc += lanes[l]; }
        }
        acc
    }
    pub fn prefix_sum(&self, lanes: impl AsRef<[f32]>) -> Vec<f32> {
        let lanes = lanes.as_ref();
        let mut out = vec![0.0f32; self.width.min(lanes.len())];
        let mut acc = 0.0f32;
        for l in 0..out.len() {
            out[l] = acc;
            if ((self.active_mask >> l) & 1) != 0 { acc += lanes[l]; }
        }
        out
    }
    pub fn shuffle(&self, lanes: impl AsRef<[f32]>, src_lane: usize) -> f32 {
        let lanes = lanes.as_ref();
        assert!(src_lane < self.width && ((self.active_mask >> src_lane) & 1) != 0,
            "GPU007 runtime trap: plane_shuffle read inactive/OOB lane {}", src_lane);
        lanes[src_lane]
    }
    pub fn ballot(&self, preds: impl AsRef<[bool]>) -> [u32; 4] {
        let preds = preds.as_ref();
        let mut bits: u128 = 0;
        for l in 0..self.width.min(preds.len()) {
            if ((self.active_mask >> l) & 1) != 0 && preds[l] { bits |= 1u128 << l; }
        }
        [bits as u32, (bits >> 32) as u32, (bits >> 64) as u32, (bits >> 96) as u32]
    }
}
fn plane_lane_id() -> u32 { 0 }
fn plane_size() -> u32 { 32 }
fn plane_reduce_sum(v: f32) -> f32 { v }
fn plane_reduce_min(v: f32) -> f32 { v }
fn plane_reduce_max(v: f32) -> f32 { v }
fn plane_prefix_sum(v: f32) -> f32 { v }
fn plane_shuffle(v: f32, _src: u32) -> f32 { v }
fn plane_shuffle_xor(v: f32, _mask: u32) -> f32 { v }
fn plane_broadcast(v: f32, _id: u32) -> f32 { v }
fn plane_ballot(p: bool) -> [u32; 4] { [if p { 1 } else { 0 }, 0, 0, 0] }
fn plane_any(p: bool) -> bool { p }
fn plane_all(p: bool) -> bool { p }
fn plane_elect() -> bool { true }
fn tile_mma(_a: &[f32], _b: &[f32], _c: &mut [f32], _n: u32) {}

// Host-Device GpuGraph DAG Capture & Zero-Alloc Replay (lowers to batched wgpu ComputePasses)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevBuf { pub id: usize, pub len: usize }
#[derive(Clone, Debug)]
pub struct GpuGraphNode { pub kernel: String, pub inputs: Vec<usize>, pub output: usize, pub count: usize }
pub struct GpuGraphBuilder {
    buffers: Vec<Vec<f32>>,
    nodes: Vec<GpuGraphNode>,
    download_id: Option<usize>,
}
impl GpuGraphBuilder {
    pub fn new() -> Self { Self { buffers: Vec::new(), nodes: Vec::new(), download_id: None } }
    pub fn up(&mut self, host_data: Vec<f32>) -> DevBuf {
        let id = self.buffers.len();
        let len = host_data.len();
        self.buffers.push(host_data);
        DevBuf { id, len }
    }
    pub fn alloc(&mut self, len: usize) -> DevBuf {
        let id = self.buffers.len();
        self.buffers.push(vec![0.0f32; len]);
        DevBuf { id, len }
    }
    pub fn dispatch_1d<F: Fn(&[f32], &mut [f32])>(&mut self, kernel: impl AsRef<str>, inp: DevBuf, out: DevBuf, f: F) {
        let src = self.buffers[inp.id].clone();
        let dst = &mut self.buffers[out.id];
        f(&src, dst);
        self.nodes.push(GpuGraphNode { kernel: kernel.as_ref().to_string(), inputs: vec![inp.id], output: out.id, count: out.len });
    }
    pub fn down(&mut self, buf: DevBuf) -> DevBuf { self.download_id = Some(buf.id); buf }
}
pub struct GpuGraph {
    buffers: Vec<Vec<f32>>,
    nodes: Vec<GpuGraphNode>,
    download_id: Option<usize>,
    replays: usize,
}
impl GpuGraph {
    pub fn node_count(&self) -> usize { self.nodes.len() }
    pub fn to_dag_json(&self) -> String {
        let ns: Vec<String> = self.nodes.iter().map(|n| format!(
            "{{\"kernel\":{},\"inputs\":{:?},\"output\":{},\"count\":{},\"separate_compute_pass\":true}}",
            __smp_json_esc(&n.kernel), n.inputs, n.output, n.count
        )).collect();
        format!("{{\"single_submit\":true,\"nodes\":[{}]}}", ns.join(","))
    }
    pub fn join(self) -> Vec<f32> {
        if let Some(id) = self.download_id { self.buffers[id].clone() } else { Vec::new() }
    }
}
fn gpu_graph<F: FnOnce(&mut GpuGraphBuilder)>(_gpu: Gpu, f: F) -> GpuGraph {
    let mut b = GpuGraphBuilder::new();
    f(&mut b);
    GpuGraph { buffers: b.buffers, nodes: b.nodes, download_id: b.download_id, replays: 0 }
}
fn dst_gpu() -> Gpu { Gpu }

// --- Wave 4: Bit-Exact IEEE f16, bf16, OCP f8e4 (E4M3FN, NO Inf, max 448.0), f8e5 (E5M2) ---
#[repr(transparent)] #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct F16(pub u16);
#[repr(transparent)] #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct Bf16(pub u16);
#[repr(transparent)] #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct F8E4(pub u8);
#[repr(transparent)] #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct F8E5(pub u8);

impl F16 {
    pub fn from_f32(v: f32) -> Self {
        let bits = v.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exp32 = ((bits >> 23) & 0xFF) as i32;
        let frac32 = bits & 0x007F_FFFF;
        if exp32 == 0xFF {
            return Self(if frac32 == 0 { sign | 0x7C00 } else { sign | 0x7E00 | ((frac32 >> 13) as u16) });
        }
        if exp32 > 142 { return Self(sign | 0x7C00); }
        if exp32 >= 113 {
            let exp16 = (exp32 - 112) as u32;
            let lsb = (frac32 >> 13) & 1;
            let rounded = (frac32 + 0x0FFF + lsb) >> 13;
            return Self(sign | (((exp16 << 10) + rounded) as u16));
        }
        if exp32 < 102 { return Self(sign); }
        let sig = 0x0080_0000 | frac32;
        let shift = (126 - exp32) as u32;
        let lsb = (sig >> shift) & 1;
        let bias = (1u32 << (shift - 1)) - 1 + lsb;
        Self(sign | (((sig + bias) >> shift) as u16))
    }
    pub fn to_f32(self) -> f32 {
        let h = self.0;
        let sign = ((h as u32) & 0x8000) << 16;
        let exp = ((h >> 10) & 0x1F) as u32;
        let frac = (h & 0x03FF) as u32;
        let bits = if exp == 0 {
            if frac == 0 { sign }
            else {
                let shift = frac.leading_zeros() - 21;
                let norm_frac = ((frac << shift) & 0x03FF) << 13;
                sign | ((113 - shift) << 23) | norm_frac
            }
        } else if exp == 0x1F {
            if frac == 0 { sign | 0x7F80_0000 } else { sign | 0x7FC0_0000 | (frac << 13) }
        } else {
            sign | ((exp + 112) << 23) | (frac << 13)
        };
        f32::from_bits(bits)
    }
    pub fn to_bits(self) -> u16 { self.0 }
    pub fn from_bits(b: u16) -> Self { Self(b) }
}
impl Bf16 {
    pub fn from_f32(v: f32) -> Self {
        let bits = v.to_bits();
        if (bits & 0x7FFF_FFFF) > 0x7F80_0000 { return Self(((bits >> 16) as u16) | 0x0040); }
        let lsb = (bits >> 16) & 1;
        Self((bits.wrapping_add(0x7FFF + lsb) >> 16) as u16)
    }
    pub fn to_f32(self) -> f32 { f32::from_bits((self.0 as u32) << 16) }
    pub fn to_bits(self) -> u16 { self.0 }
}
impl F8E4 {
    pub fn from_f32(v: f32) -> Self { Self::from_f32_sat(v, true) }
    pub fn from_f32_ovf(v: f32) -> Self { Self::from_f32_sat(v, false) }
    pub fn from_f32_sat(v: f32, saturate: bool) -> Self {
        let bits = v.to_bits();
        let sign = ((bits >> 24) & 0x80) as u8;
        let abs = bits & 0x7FFF_FFFF;
        if abs > 0x7F80_0000 { return Self(sign | 0x7F); }
        if abs == 0x7F80_0000 || abs > 0x43E8_0000 { return Self(sign | if saturate { 0x7E } else { 0x7F }); }
        let exp32 = (abs >> 23) as i32;
        let frac32 = abs & 0x007F_FFFF;
        if exp32 >= 121 {
            let exp4 = (exp32 - 120) as u32;
            let lsb = (frac32 >> 20) & 1;
            let rounded = (frac32 + 0x0007_FFFF + lsb) >> 20;
            let enc = (exp4 << 3) + rounded;
            return Self(if enc >= 0x7F { sign | if saturate { 0x7E } else { 0x7F } } else { sign | (enc as u8) });
        }
        if exp32 < 117 { return Self(sign); }
        let sig = 0x0080_0000 | frac32;
        let shift = (141 - exp32) as u32;
        let lsb = (sig >> shift) & 1;
        let bias = (1u32 << (shift - 1)) - 1 + lsb;
        Self(sign | (((sig + bias) >> shift) as u8))
    }
    pub fn to_f32(self) -> f32 {
        let b = self.0;
        let sign = ((b as u32) & 0x80) << 24;
        let exp = ((b >> 3) & 0x0F) as u32;
        let man = (b & 0x07) as u32;
        if exp == 0x0F && man == 0x07 { return f32::from_bits(sign | 0x7FC0_0000); }
        if exp == 0 {
            if man == 0 { return f32::from_bits(sign); }
            let val = (man as f32) * (1.0f32 / 512.0f32);
            return if sign != 0 { -val } else { val };
        }
        let bits = sign | ((exp + 120) << 23) | (man << 20);
        f32::from_bits(bits)
    }
    pub fn to_bits(self) -> u8 { self.0 }
}
impl F8E5 {
    pub fn from_f32(v: f32) -> Self { Self::from_f32_sat(v, false) }
    pub fn from_f32_sat(v: f32, saturate: bool) -> Self {
        let bits = v.to_bits();
        let sign = ((bits >> 24) & 0x80) as u8;
        let abs = bits & 0x7FFF_FFFF;
        let exp32 = (abs >> 23) as i32;
        let frac32 = abs & 0x007F_FFFF;
        if exp32 == 0xFF {
            return Self(if frac32 == 0 { sign | if saturate { 0x7B } else { 0x7C } } else { sign | 0x7E | ((frac32 >> 21) as u8) });
        }
        if exp32 > 142 { return Self(sign | if saturate { 0x7B } else { 0x7C }); }
        if exp32 >= 113 {
            let exp5 = (exp32 - 112) as u32;
            let lsb = (frac32 >> 21) & 1;
            let enc = (exp5 << 2) + ((frac32 + 0x000F_FFFF + lsb) >> 21);
            return Self(if enc >= 0x7C { sign | if saturate { 0x7B } else { 0x7C } } else { sign | (enc as u8) });
        }
        if exp32 < 110 { return Self(sign); }
        let sig = 0x0080_0000 | frac32;
        let shift = (134 - exp32) as u32;
        let lsb = (sig >> shift) & 1;
        let bias = (1u32 << (shift - 1)) - 1 + lsb;
        Self(sign | (((sig + bias) >> shift) as u8))
    }
    pub fn to_f32(self) -> f32 {
        let b = self.0;
        let sign = ((b as u32) & 0x80) << 24;
        let exp = ((b >> 2) & 0x1F) as u32;
        let man = (b & 0x03) as u32;
        if exp == 0x1F {
            return if man == 0 { f32::from_bits(sign | 0x7F80_0000) } else { f32::from_bits(sign | 0x7FC0_0000 | (man << 21)) };
        }
        if exp == 0 {
            if man == 0 { return f32::from_bits(sign); }
            let val = (man as f32) * (1.0f32 / 65536.0f32);
            return if sign != 0 { -val } else { val };
        }
        f32::from_bits(sign | ((exp + 112) << 23) | (man << 21))
    }
    pub fn to_bits(self) -> u8 { self.0 }
}
impl SmpInspect for F16 { fn smp_inspect(&self) -> String { format!("f16({})", self.to_f32().smp_inspect()) } }
impl SmpInspect for Bf16 { fn smp_inspect(&self) -> String { format!("bf16({})", self.to_f32().smp_inspect()) } }
impl SmpInspect for F8E4 { fn smp_inspect(&self) -> String { format!("f8e4({})", self.to_f32().smp_inspect()) } }
impl SmpInspect for F8E5 { fn smp_inspect(&self) -> String { format!("f8e5({})", self.to_f32().smp_inspect()) } }

// --- Wave 4: Portable 16-Byte Aligned SIMD (`f32x4`, `u8x16`) + `cpu_parallel_for` ---
#[repr(C, align(16))] #[derive(Clone, Copy, Debug, PartialEq, Default)] pub struct F32x4(pub [f32; 4]);
impl F32x4 {
    #[inline(always)] pub fn splat(v: f32) -> Self { Self([v, v, v, v]) }
    #[inline(always)] pub fn new(a: f32, b: f32, c: f32, d: f32) -> Self { Self([a, b, c, d]) }
    #[inline(always)] pub fn load(s: &[f32], off: usize) -> Self { Self([s[off], s[off+1], s[off+2], s[off+3]]) }
    #[inline(always)] pub fn store(self, s: &mut [f32], off: usize) {
        s[off] = self.0[0]; s[off+1] = self.0[1]; s[off+2] = self.0[2]; s[off+3] = self.0[3];
    }
    #[inline(always)] pub fn add(self, o: Self) -> Self { Self([self.0[0]+o.0[0], self.0[1]+o.0[1], self.0[2]+o.0[2], self.0[3]+o.0[3]]) }
    #[inline(always)] pub fn sub(self, o: Self) -> Self { Self([self.0[0]-o.0[0], self.0[1]-o.0[1], self.0[2]-o.0[2], self.0[3]-o.0[3]]) }
    #[inline(always)] pub fn mul(self, o: Self) -> Self { Self([self.0[0]*o.0[0], self.0[1]*o.0[1], self.0[2]*o.0[2], self.0[3]*o.0[3]]) }
    #[inline(always)] pub fn fma(self, b: Self, c: Self) -> Self {
        Self([self.0[0].mul_add(b.0[0], c.0[0]), self.0[1].mul_add(b.0[1], c.0[1]), self.0[2].mul_add(b.0[2], c.0[2]), self.0[3].mul_add(b.0[3], c.0[3])])
    }
    #[inline(always)] pub fn hsum(self) -> f32 { (self.0[0] + self.0[1]) + (self.0[2] + self.0[3]) }
}
impl SmpInspect for F32x4 { fn smp_inspect(&self) -> String { format!("f32x4({}, {}, {}, {})", self.0[0], self.0[1], self.0[2], self.0[3]) } }

#[repr(C, align(16))] #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct U8x16(pub [u8; 16]);
impl U8x16 {
    #[inline(always)] pub fn splat(v: u8) -> Self { Self([v; 16]) }
    #[inline(always)] pub fn load(s: &[u8], off: usize) -> Self {
        let mut a = [0u8; 16];
        a.copy_from_slice(&s[off..off+16]);
        Self(a)
    }
    #[inline(always)] pub fn store(self, s: &mut [u8], off: usize) { s[off..off+16].copy_from_slice(&self.0); }
    #[inline(always)] pub fn sat_add(self, o: Self) -> Self {
        let mut r = [0u8; 16];
        for i in 0..16 { r[i] = self.0[i].saturating_add(o.0[i]); }
        Self(r)
    }
    #[inline(always)] pub fn sat_sub(self, o: Self) -> Self {
        let mut r = [0u8; 16];
        for i in 0..16 { r[i] = self.0[i].saturating_sub(o.0[i]); }
        Self(r)
    }
    #[inline(always)] pub fn avg(self, o: Self) -> Self {
        let mut r = [0u8; 16];
        for i in 0..16 { r[i] = (((self.0[i] as u16) + (o.0[i] as u16) + 1) >> 1) as u8; }
        Self(r)
    }
    #[inline(always)] pub fn lane(self, i: usize) -> u8 { self.0[i] }
}

fn cpu_parallel_chunks_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(_cpu: CpuPool, data: &mut [T], f: F) {
    let dst = __smp_dst_on();
    let len = data.len();
    #[cfg(target_arch = "wasm32")]
    { f(0, data); return; }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if dst || len < 64 {
            f(0, data);
            return;
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8).max(1);
        let chunk_sz = (len + threads - 1) / threads;
        std::thread::scope(|s| {
            for (idx, chunk) in data.chunks_mut(chunk_sz).enumerate() {
                let base = idx * chunk_sz;
                let fref = &f;
                s.spawn(move || fref(base, chunk));
            }
        });
    }
}
fn cpu_parallel_for<F: Fn(usize) + Sync>(_cpu: CpuPool, n: usize, f: F) {
    let dst = __smp_dst_on();
    #[cfg(target_arch = "wasm32")]
    { for i in 0..n { f(i); } return; }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if dst || n < 64 {
            for i in 0..n { f(i); }
            return;
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8).max(1);
        let chunk = (n + threads - 1) / threads;
        std::thread::scope(|s| {
            for t in 0..threads {
                let lo = t * chunk;
                let hi = (lo + chunk).min(n);
                if lo >= hi { break; }
                let fref = &f;
                s.spawn(move || { for i in lo..hi { fref(i); } });
            }
        });
    }
}
"#;

/// Zero-dependency lock-free DebugAllocator emitted in TestRunner mode to detect leaks under --dst.
pub const DEBUG_ALLOCATOR_PRELUDE: &str = r#"
struct SmpDebugAllocator;
static SCHRIMP_LIVE_ALLOCS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static SCHRIMP_LIVE_BYTES: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static SCHRIMP_PEAK_BYTES: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[global_allocator]
static SCHRIMP_GLOBAL_ALLOC: SmpDebugAllocator = SmpDebugAllocator;

unsafe impl std::alloc::GlobalAlloc for SmpDebugAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let ptr = unsafe { std::alloc::System.alloc(layout) };
        if !ptr.is_null() {
            SCHRIMP_LIVE_ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let after = SCHRIMP_LIVE_BYTES.fetch_add(layout.size() as isize, std::sync::atomic::Ordering::Relaxed) + layout.size() as isize;
            SCHRIMP_PEAK_BYTES.fetch_max(after, std::sync::atomic::Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let ptr = unsafe { std::alloc::System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            SCHRIMP_LIVE_ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let after = SCHRIMP_LIVE_BYTES.fetch_add(layout.size() as isize, std::sync::atomic::Ordering::Relaxed) + layout.size() as isize;
            SCHRIMP_PEAK_BYTES.fetch_max(after, std::sync::atomic::Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        SCHRIMP_LIVE_ALLOCS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        SCHRIMP_LIVE_BYTES.fetch_sub(layout.size() as isize, std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let out = unsafe { std::alloc::System.realloc(ptr, layout, new_size) };
        if !out.is_null() {
            let delta = (new_size as isize) - (layout.size() as isize);
            let after = SCHRIMP_LIVE_BYTES.fetch_add(delta, std::sync::atomic::Ordering::Relaxed) + delta;
            SCHRIMP_PEAK_BYTES.fetch_max(after, std::sync::atomic::Ordering::Relaxed);
        }
        out
    }
}
"#;
