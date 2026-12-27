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

#[derive(Clone, Copy, Debug)] pub struct Gpu;
#[derive(Clone, Copy, Debug)] pub struct CpuPool;
#[derive(Clone, Copy, Debug)] pub struct Clock;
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

#[derive(Clone, Copy, Debug)] pub struct Rng;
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

#[derive(Clone, Copy, Debug)] pub struct Io;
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

// Files. In a test they are in memory: a test changes nothing on the disk, and gives the same everywhere. What
// happens and what the errors say is the same in both, on every system.
#[derive(Clone, Copy, Debug)] pub struct Fs;
impl Fs { pub fn read_text(&self, path: &str) -> Result<String, String> { String::from_utf8(self.read_bytes(path)?).map_err(|_| format!("not a text in UTF-8: {}", path)) } }
impl Fs { pub fn read_bytes(&self, path: &str) -> Result<Vec<u8>, String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_read(path, 0, usize::MAX) } else { __smp_disk(path, false, std::fs::read(path)) } } }
impl Fs { pub fn read_part(&self, path: &str, from: u64, most: usize) -> Result<Vec<u8>, String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_read(path, from, most) } else { __smp_disk_part(path, from, most) } } }
impl Fs { pub fn write_text(&self, path: &str, text: &str) -> Result<(), String> { self.write_bytes(path, text.as_bytes()) } }
impl Fs { pub fn write_bytes(&self, path: &str, data: &[u8]) -> Result<(), String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_write(path, data, false) } else { __smp_disk(path, false, std::fs::write(path, data)) } } }
impl Fs { pub fn append_text(&self, path: &str, text: &str) -> Result<(), String> { self.append_bytes(path, text.as_bytes()) } }
impl Fs { pub fn append_bytes(&self, path: &str, data: &[u8]) -> Result<(), String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_write(path, data, true) } else { __smp_disk(path, false, __smp_disk_append(path, data)) } } }
impl Fs { pub fn exists(&self, path: &str) -> bool { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_at(path).is_ok() } else { std::path::Path::new(path).exists() } } }
impl Fs { pub fn is_dir(&self, path: &str) -> bool { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_at(path) == Ok(None) } else { std::path::Path::new(path).is_dir() } } }
impl Fs { pub fn is_link(&self, path: &str) -> bool { let path = &*__smp_path(path); if __smp_in_test() { false } else { std::path::Path::new(path).is_symlink() } } }
impl Fs { pub fn size(&self, path: &str) -> Result<u64, String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_file(path).map(|f| f.0) } else { __smp_disk_file(path).map(|m| m.len()) } } }
impl Fs { pub fn modified_ms(&self, path: &str) -> Result<u64, String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_file(path).map(|f| f.1) } else { __smp_disk_file(path).and_then(|m| __smp_disk(path, false, m.modified())).map(__smp_ms) } } }
impl Fs { pub fn list(&self, path: &str) -> Result<Vec<String>, String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_list(path) } else { __smp_disk_list(path) } } }
impl Fs { pub fn make_dir(&self, path: &str) -> Result<(), String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_make_dir(path) } else { __smp_disk_make_dir(path) } } }
impl Fs { pub fn delete(&self, path: &str) -> Result<(), String> { let path = &*__smp_path(path); if __smp_in_test() { __smp_mem_delete(path) } else { __smp_disk(path, true, __smp_disk_delete(path)) } } }
impl Fs { pub fn rename(&self, from: &str, to: &str) -> Result<(), String> { let (from, to) = (&*__smp_path(from), &*__smp_path(to)); if __smp_in_test() { __smp_mem_rename(from, to) } else { __smp_disk_rename(from, to) } } }

// `..` takes away the name before it, on every system: not only if that is a folder, and not where a link leads.
fn __smp_path(path: &str) -> std::borrow::Cow<'_, str> {
    let cut = |c| c == '/' || (cfg!(windows) && c == '\\');
    if !path.split(cut).any(|p| p == "..") { return path.into(); }
    // `/`, `C:/`: nothing is above them.
    let top = |parts: &[&str]| parts.iter().all(|t| t.is_empty() || (cfg!(windows) && t.ends_with(':')));
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(cut) {
        match p {
            "." => {}
            // Two `/` begin the path to another computer.
            "" if !parts.is_empty() && !(cfg!(windows) && parts == [""]) => {}
            ".." if parts.last().is_some_and(|l| *l != "..") => if !top(&parts) { parts.pop(); },
            p => parts.push(p),
        }
    }
    let end = if parts.is_empty() { "." } else if top(&parts) { "/" } else { "" };
    (parts.join("/") + end).into()
}

// `kind` is the name of an `ErrorKind`: Rust 1.82 has these kinds, and no way to write some of them.
fn __smp_file_error(kind: &str, path: &str) -> Option<String> {
    let why = match kind {
        "NotFound" => "no such file or folder",
        "NotADirectory" => "not a folder",
        "IsADirectory" => "it is a folder",
        "DirectoryNotEmpty" => "the folder is not empty",
        "AlreadyExists" => "there is one with this name",
        "IntoItself" => "a folder cannot go into itself",
        "PermissionDenied" => "no permission",
        "StorageFull" => "the disk is full",
        _ => return None,
    };
    Some(format!("{}: {}", why, path))
}
fn __smp_file_fail<T>(kind: &str, path: &str) -> Result<T, String> { Err(__smp_file_error(kind, path).expect("one of the errors with a text")) }
// Systems do not agree on what is wrong with a folder in the place of a file, and with a path that goes through a file.
fn __smp_disk<T>(path: &str, folders: bool, got: std::io::Result<T>) -> Result<T, String> {
    let at = std::path::Path::new(path);
    got.map_err(|e| {
        let kind = format!("{:?}", e.kind());
        let kind = match kind.as_str() {
            "NotADirectory" | "NotFound" => if at.exists() { "NotADirectory" } else { "NotFound" },
            "PermissionDenied" if !folders && at.is_dir() => "IsADirectory",
            k => k,
        };
        __smp_file_error(kind, path).unwrap_or_else(|| format!("{}: {}", e, path))
    })
}
fn __smp_disk_file(path: &str) -> Result<std::fs::Metadata, String> {
    let m = __smp_disk(path, false, std::fs::metadata(path))?;
    if m.is_dir() { __smp_file_fail("IsADirectory", path) } else { Ok(m) }
}
fn __smp_ms(t: std::time::SystemTime) -> u64 { t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }
fn __smp_disk_part(path: &str, from: u64, most: usize) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek};
    let left = __smp_disk_file(path)?.len().saturating_sub(from);
    let read = || {
        let mut f = std::fs::File::open(path)?;
        f.seek(std::io::SeekFrom::Start(from))?;
        let mut out = Vec::new();
        out.try_reserve_exact(left.min(most as u64) as usize)?;
        f.take(most as u64).read_to_end(&mut out)?;
        Ok(out)
    };
    __smp_disk(path, false, read())
}
fn __smp_disk_append(path: &str, data: &[u8]) -> std::io::Result<()> {
    std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).create(true).open(path)?, data)
}
fn __smp_disk_list(path: &str) -> Result<Vec<String>, String> {
    let names = || std::fs::read_dir(path)?.map(|e| Ok(e?.file_name())).collect::<std::io::Result<Vec<_>>>();
    let names = __smp_disk(path, true, names())?;
    let texts: Result<Vec<String>, _> = names.into_iter().map(|n| n.into_string()).collect();
    let mut texts = texts.map_err(|n| format!("a name that is not Unicode, {:?}: {}", n, path))?;
    texts.sort_unstable();
    Ok(texts)
}
fn __smp_disk_make_dir(path: &str) -> Result<(), String> {
    match std::fs::create_dir_all(path) {
        Err(e) if format!("{:?}", e.kind()) == "NotADirectory" => __smp_file_fail("AlreadyExists", path),
        made => __smp_disk(path, true, made),
    }
}
// Of a link the link, never what it points to. A folder only if it is empty.
fn __smp_disk_delete(path: &str) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(path)?;
    let as_dir = m.is_dir() || (cfg!(windows) && m.is_symlink() && std::path::Path::new(path).is_dir());
    if as_dir { std::fs::remove_dir(path) } else { std::fs::remove_file(path) }
}
fn __smp_disk_rename(from: &str, to: &str) -> Result<(), String> {
    let m = __smp_disk(from, false, std::fs::symlink_metadata(from))?;
    if std::fs::symlink_metadata(to).is_ok_and(|t| t.is_dir() || m.is_dir()) {
        return __smp_file_fail("AlreadyExists", to);
    }
    std::fs::rename(from, to).or_else(|e| {
        // Every system has other words for these two.
        let folder = std::path::Path::new(to).parent().filter(|f| *f != std::path::Path::new("")).unwrap_or(std::path::Path::new("."));
        if !folder.is_dir() { return __smp_file_fail("NotFound", to); }
        let into_itself = m.is_dir() && matches!((folder.canonicalize(), std::path::Path::new(from).canonicalize()), (Ok(f), Ok(d)) if f.starts_with(&d));
        if into_itself { __smp_file_fail("IntoItself", to) } else { __smp_disk(to, false, Err(e)) }
    })
}

// What a test gives a program: files, arguments and input. And what the program printed.
struct SmpWorld {
    // A folder has no content. The top folder has the empty name.
    files: std::collections::BTreeMap<String, Option<(Vec<u8>, u64)>>,
    room: usize,
    env: std::collections::BTreeMap<String, String>,
    args: Vec<String>,
    input: std::io::Cursor<Vec<u8>>,
    out: String,
    err: String,
    // What programs and addresses answer, and what was asked of them.
    programs: Vec<(String, ExecOutcome)>,
    ran: Vec<Command>,
    replies: Vec<(String, Result<HttpReply, String>)>,
    requests: Vec<HttpRequest>,
}
static SMP_WORLD: std::sync::Mutex<SmpWorld> = std::sync::Mutex::new(SmpWorld {
    files: std::collections::BTreeMap::new(), room: usize::MAX, env: std::collections::BTreeMap::new(), args: Vec::new(), input: std::io::Cursor::new(Vec::new()), out: String::new(), err: String::new(),
    programs: Vec::new(), ran: Vec::new(), replies: Vec::new(), requests: Vec::new(),
});
fn __smp_world() -> std::sync::MutexGuard<'static, SmpWorld> { SMP_WORLD.lock().unwrap_or_else(|e| e.into_inner()) }
fn __smp_reset_world() {
    let mut w = __smp_world();
    *w = SmpWorld { files: Default::default(), room: usize::MAX, env: Default::default(), args: Vec::new(), input: Default::default(), out: String::new(), err: String::new(), programs: Vec::new(), ran: Vec::new(), replies: Vec::new(), requests: Vec::new() };
}
fn dst_fs() -> Fs { Fs }
fn dst_env() -> Env { Env }
fn dst_set_env(name: &str, value: &str) { __smp_world().env.insert(name.to_string(), value.to_string()); }
fn dst_disk_room(bytes: usize) { __smp_world().room = bytes; }
fn dst_args(args: &[String]) { __smp_world().args = args.to_vec(); }
fn dst_input(text: &str) { __smp_world().input = std::io::Cursor::new(text.as_bytes().to_vec()); }
fn dst_output() -> String { __smp_world().out.clone() }
fn dst_errors() -> String { __smp_world().err.clone() }

// The parts of a path without `.` and `..`, joined with `/`.
fn __smp_mem_name(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => drop(parts.pop()),
            p => parts.push(p),
        }
    }
    parts.join("/")
}
fn __smp_mem_folder_of(name: &str) -> &str { name.rsplit_once('/').map_or("", |(folder, _)| folder) }
// Of a file its size and the time of its last change, of a folder nothing.
fn __smp_mem_at(path: &str) -> Result<Option<(u64, u64)>, String> {
    let name = __smp_mem_name(path);
    match __smp_world().files.get(&name) {
        Some(f) => Ok(f.as_ref().map(|(data, at)| (data.len() as u64, *at))),
        None if name.is_empty() && !path.is_empty() => Ok(None),
        None => __smp_file_fail("NotFound", path),
    }
}
fn __smp_mem_file(path: &str) -> Result<(u64, u64), String> {
    match __smp_mem_at(path)? {
        Some(f) => Ok(f),
        None => __smp_file_fail("IsADirectory", path),
    }
}
fn __smp_mem_read(path: &str, from: u64, most: usize) -> Result<Vec<u8>, String> {
    __smp_mem_file(path)?;
    let w = __smp_world();
    let data = w.files[&__smp_mem_name(path)].as_ref().map_or(&[][..], |f| &f.0);
    let from = (from.min(data.len() as u64)) as usize;
    Ok(data[from..from + most.min(data.len() - from)].to_vec())
}
// A disk that is full keeps the part that still had room, as real ones do.
fn __smp_mem_write(path: &str, data: &[u8], append: bool) -> Result<(), String> {
    let name = __smp_mem_name(path);
    if path.is_empty() || __smp_mem_at(&format!("/{}", __smp_mem_folder_of(&name))) != Ok(None) {
        return __smp_file_fail("NotFound", path);
    }
    if __smp_mem_at(path) == Ok(None) {
        return __smp_file_fail("IsADirectory", path);
    }
    let now = Clock.now_ms();
    let w = &mut *__smp_world();
    let f = w.files.entry(name).or_default().get_or_insert_with(Default::default);
    if !append {
        w.room = w.room.saturating_add(f.0.len());
        f.0 = Vec::new();
    }
    let fits = data.len().min(w.room);
    if w.room != usize::MAX { w.room -= fits; }
    f.0.extend_from_slice(&data[..fits]);
    f.1 = now;
    if fits < data.len() { __smp_file_fail("StorageFull", path) } else { Ok(()) }
}
fn __smp_mem_list(path: &str) -> Result<Vec<String>, String> {
    if __smp_mem_at(path)?.is_some() {
        return __smp_file_fail("NotADirectory", path);
    }
    let folder = __smp_mem_name(path);
    Ok(__smp_world().files.keys().filter(|n| !n.is_empty() && __smp_mem_folder_of(n) == folder).map(|n| n[n.rfind('/').map_or(0, |i| i + 1)..].to_string()).collect())
}
fn __smp_mem_make_dir(path: &str) -> Result<(), String> {
    let name = __smp_mem_name(path);
    let ends = name.match_indices('/').map(|(i, _)| i).chain([name.len()]);
    let folders: Vec<&str> = ends.map(|i| &name[..i]).filter(|f| !f.is_empty()).collect();
    if path.is_empty() {
        return __smp_file_fail("NotFound", path);
    }
    for f in folders {
        if !__smp_world().files.entry(f.to_string()).or_default().is_none() {
            return __smp_file_fail("AlreadyExists", path);
        }
    }
    Ok(())
}
fn __smp_mem_delete(path: &str) -> Result<(), String> {
    if __smp_mem_at(path)?.is_none() && !__smp_mem_list(path)?.is_empty() {
        return __smp_file_fail("DirectoryNotEmpty", path);
    }
    let mut w = __smp_world();
    let size = w.files.remove(&__smp_mem_name(path)).flatten().map_or(0, |f| f.0.len());
    w.room = w.room.saturating_add(size);
    Ok(())
}
fn __smp_mem_rename(from: &str, to: &str) -> Result<(), String> {
    let (is, (old, new)) = (__smp_mem_at(from)?, (__smp_mem_name(from), __smp_mem_name(to)));
    let there = __smp_mem_at(to);
    if to.is_empty() || __smp_mem_at(&format!("/{}", __smp_mem_folder_of(&new))) != Ok(None) {
        return __smp_file_fail("NotFound", to);
    }
    if there == Ok(None) || (is.is_none() && there.is_ok()) {
        return __smp_file_fail("AlreadyExists", to);
    }
    if new.starts_with(&format!("{}/", old)) {
        return __smp_file_fail("IntoItself", to);
    }
    let mut w = __smp_world();
    let moved: Vec<String> = w.files.keys().filter(|n| **n == old || n.starts_with(&format!("{}/", old))).cloned().collect();
    for n in moved {
        let f = w.files.remove(&n).expect("a name of the map");
        w.files.insert(format!("{}{}", new, &n[old.len()..]), f);
    }
    Ok(())
}

// The variables of the system hold keys and passwords, so they are no part of `Io`.
#[derive(Clone, Copy, Debug)] pub struct Env;
impl Env { pub fn var(&self, name: &str) -> Option<String> { if __smp_in_test() { __smp_world().env.get(name).cloned() } else { std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()) } } }

// Other programs. In a test none is started: the test says what they answer.
#[derive(Clone, Copy, Debug)] pub struct Exec;
#[derive(Clone, Debug, PartialEq)] pub struct Command { pub program: String, pub args: Vec<String>, pub folder: String, pub env: Vec<String>, pub input: Vec<u8>, pub shown: bool, pub seconds: u32 }
impl Command { pub fn new(program: String, args: Vec<String>) -> Self { Command { program, args, folder: String::new(), env: Vec::new(), input: Vec::new(), shown: false, seconds: 0 } } }
#[derive(Clone, Debug, PartialEq)] pub struct ExecOutcome { pub code: i32, pub out: Vec<u8>, pub err: String }
impl ExecOutcome { pub fn new(code: i32, out: String, err: String) -> Self { ExecOutcome { code, out: out.into_bytes(), err } } }
impl ExecOutcome { pub fn text(&self) -> Result<String, String> { String::from_utf8(self.out.clone()).map_err(|_| "the output is not a text in UTF-8".to_string()) } }
impl Exec { pub fn run(&self, program: &str, args: &[String]) -> Result<String, String> { let o = self.outcome(&Command::new(program.to_string(), args.to_vec()))?; __smp_ended(program, &o)?; o.text().map_err(|e| format!("{}: {}", e, program)) } }
impl Exec { pub fn show(&self, program: &str, args: &[String]) -> Result<(), String> { __smp_ended(program, &self.outcome(&Command { shown: true, ..Command::new(program.to_string(), args.to_vec()) })?) } }
impl Exec { pub fn outcome(&self, command: &Command) -> Result<ExecOutcome, String> { __smp_check_command(command)?; if __smp_in_test() { __smp_prepared(command) } else { __smp_started(command) } } }
// The last line of what a program says about an error is mostly the one that tells what is wrong.
fn __smp_ended(program: &str, o: &ExecOutcome) -> Result<(), String> {
    let why = o.err.lines().rev().map(str::trim).find(|l| !l.is_empty()).map_or(String::new(), |l| format!(": {}", l));
    if o.code == 0 { Ok(()) } else { Err(format!("{} ended with {}{}", program, o.code, why)) }
}
fn __smp_check_command(c: &Command) -> Result<(), String> {
    match c.env.iter().find(|e| e.find('=').unwrap_or(0) == 0 || e.contains('\0')) {
        // The value may be a key.
        Some(e) => Err(format!("a variable is `NAME=value`: {}", e.split('=').next().unwrap_or(""))),
        None => Ok(()),
    }
}
fn __smp_started(c: &Command) -> Result<ExecOutcome, String> {
    use std::process::Stdio;
    let path = __smp_path(&c.program);
    // `a/../b` is a file, and `b` a name to look up. A file is one of the folder of this program.
    let file = c.program.contains('/') || (cfg!(windows) && c.program.contains('\\'));
    let path = if file { std::path::absolute(&*path).unwrap_or_else(|_| (&*path).into()) } else { (&*path).into() };
    let mut p = std::process::Command::new(path);
    p.args(&c.args).envs(c.env.iter().filter_map(|e| e.split_once('=')));
    if !c.folder.is_empty() {
        let folder = __smp_path(&c.folder);
        if !std::path::Path::new(&*folder).is_dir() { return Err(format!("no such folder: {}", c.folder)); }
        p.current_dir(&*folder);
    }
    if !c.shown { p.stdout(Stdio::piped()).stderr(Stdio::piped()); }
    if !c.input.is_empty() { p.stdin(Stdio::piped()); } else if !c.shown { p.stdin(Stdio::null()); }
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => format!("no such program: {}", c.program),
        std::io::ErrorKind::PermissionDenied => format!("no permission: {}", c.program),
        _ => format!("{}: {}", e, c.program),
    };
    let late = || format!("no end after {} seconds: {}", c.seconds, c.program);
    let mut child = __smp_spawn(&mut p).map_err(failed)?;
    // Not before: a page has no clock, and no programs either.
    let until = (c.seconds > 0).then(|| std::time::Instant::now() + std::time::Duration::from_secs(c.seconds as u64));
    if let Some(mut to) = child.stdin.take() {
        // A program may print before it has read everything, or end without reading.
        let input = c.input.clone();
        std::thread::spawn(move || drop(std::io::Write::write_all(&mut to, &input)));
    }
    let (out, err) = (__smp_reads(child.stdout.take()), __smp_reads(child.stderr.take()));
    let mut pause = std::time::Duration::from_millis(1);
    let status = loop {
        let Some(until) = until else { break child.wait().map_err(failed)? };
        if let Some(s) = child.try_wait().map_err(failed)? { break s; }
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(late());
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(std::time::Duration::from_millis(20));
    };
    // What it has started itself may still write.
    let read = |from: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>| match until {
        None => from.recv().map_err(|_| late()),
        Some(u) => from.recv_timeout(u.saturating_duration_since(std::time::Instant::now()).max(std::time::Duration::from_millis(100))).map_err(|_| late()),
    };
    let (out, err) = (read(out)?.map_err(failed)?, read(err)?.map_err(failed)?);
    Ok(ExecOutcome { code: __smp_exit_code(status), out, err: String::from_utf8_lossy(&err).into_owned() })
}
#[cfg(not(windows))]
fn __smp_spawn(p: &mut std::process::Command) -> std::io::Result<std::process::Child> { p.spawn() }
// Windows hands a new program all that can be handed on, so also the pipes to which this one prints. Whoever reads those
// would wait for every program that the new one leaves behind.
#[cfg(windows)]
fn __smp_spawn(p: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetHandleInformation(of: *mut std::ffi::c_void, flags: *mut u32) -> i32;
        fn SetHandleInformation(of: *mut std::ffi::c_void, which: u32, flags: u32) -> i32;
    }
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let own = [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()];
    // 1 is HANDLE_FLAG_INHERIT.
    let kept = own.map(|h| { let mut f = 0; unsafe { GetHandleInformation(h, &mut f) != 0 && f & 1 == 1 && SetHandleInformation(h, 1, 0) != 0 } });
    let child = p.spawn();
    for (h, _) in own.into_iter().zip(kept).filter(|x| x.1) { unsafe { SetHandleInformation(h, 1, 1) }; }
    child
}
fn __smp_reads<R: std::io::Read + Send + 'static>(from: Option<R>) -> std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (to, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let done = from.map_or(Ok(0), |mut f| std::io::Read::read_to_end(&mut f, &mut all));
        let _ = to.send(done.map(|_| all));
    });
    got
}
fn __smp_exit_code(s: std::process::ExitStatus) -> i32 {
    #[cfg(unix)] if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&s) { return 128 + signal; }
    s.code().unwrap_or(-1)
}
// The answer whose words begin the command, and of these the longest. Several for the same words come one after the
// other, and the last one stays.
fn __smp_prepared(c: &Command) -> Result<ExecOutcome, String> {
    let line = std::iter::once(&c.program).chain(&c.args).map(|a| &a[..]).collect::<Vec<_>>().join(" ");
    let mut w = __smp_world();
    w.ran.push(c.clone());
    let begins = |words: &str| line.strip_prefix(words).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
    let words = w.programs.iter().map(|(words, _)| words).filter(|words| begins(words)).max_by_key(|words| words.len()).cloned();
    let Some(o) = words.and_then(|words| __smp_next(&mut w.programs, &words)) else { return Err(format!("no such program: {}", c.program)) };
    if !c.shown { return Ok(o); }
    w.out.push_str(&String::from_utf8_lossy(&o.out));
    w.err.push_str(&o.err);
    Ok(ExecOutcome { code: o.code, out: Vec::new(), err: String::new() })
}
fn __smp_next<T: Clone>(all: &mut Vec<(String, T)>, key: &str) -> Option<T> {
    let mut of = all.iter().enumerate().filter(|(_, (k, _))| k == key).map(|(i, _)| i);
    let first = of.next()?;
    if of.next().is_some() { Some(all.remove(first).1) } else { Some(all[first].1.clone()) }
}
fn dst_exec() -> Exec { Exec }
fn dst_program(words: &str, gives: ExecOutcome) { __smp_world().programs.push((words.to_string(), gives)); }
fn dst_ran() -> Vec<Command> { __smp_world().ran.clone() }

// The network. In a test there is none: the test says what an address answers.
#[derive(Clone, Copy, Debug)] pub struct Net;
#[derive(Clone, Debug, PartialEq)] pub struct HttpRequest { pub method: String, pub url: String, pub headers: Vec<String>, pub body: Vec<u8>, pub seconds: u32, pub most: usize }
impl HttpRequest { pub fn new(method: String, url: String) -> Self { HttpRequest { method, url, headers: Vec::new(), body: Vec::new(), seconds: 60, most: 100_000_000 } } }
impl HttpRequest { pub fn get(url: String) -> Self { Self::new("GET".to_string(), url) } }
impl HttpRequest { pub fn post(url: String, body: String) -> Self { HttpRequest { body: body.into_bytes(), ..Self::new("POST".to_string(), url) } } }
#[derive(Clone, Debug, PartialEq)] pub struct HttpReply { pub code: u32, pub headers: Vec<String>, pub body: Vec<u8> }
impl HttpReply { pub fn new(code: u32, body: String) -> Self { HttpReply { code, headers: Vec::new(), body: body.into_bytes() } } }
impl HttpReply { pub fn text(&self) -> Result<String, String> { String::from_utf8(self.body.clone()).map_err(|_| "the answer is not a text in UTF-8".to_string()) } }
impl HttpReply { pub fn header(&self, name: &str) -> Option<String> { __smp_header(&self.headers, name).map(str::to_string) } }
impl Net { pub fn get(&self, url: &str) -> Result<String, String> { let r = self.send(&HttpRequest::get(url.to_string()))?; if (200..300).contains(&r.code) { r.text().map_err(|e| format!("{}: {}", e, __smp_shown(url))) } else { Err(format!("the answer is {}: {}", r.code, __smp_shown(url))) } } }
impl Net { pub fn send(&self, request: &HttpRequest) -> Result<HttpReply, String> { __smp_send(request.clone()) } }
fn __smp_header<'a>(headers: &'a [String], name: &str) -> Option<&'a str> {
    headers.iter().filter_map(|h| h.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}
// What stands behind the `?` may be a key, and errors end up in logs.
fn __smp_shown(url: &str) -> &str { url.split(['?', '#']).next().unwrap_or(url) }
struct SmpUrl<'a> { safe: bool, host: &'a str, port: u16, path: &'a str }
fn __smp_url(url: &str) -> Result<SmpUrl<'_>, String> {
    let wrong = |why: &str| format!("{}: {}", why, __smp_shown(url));
    if !url.bytes().all(|b| (0x21..0x7f).contains(&b)) { return Err(wrong("an address has no spaces and only ASCII letters, `url_encode()` writes the others")); }
    let (safe, rest) = match url.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("https") => (true, rest),
        Some((s, rest)) if s.eq_ignore_ascii_case("http") => (false, rest),
        _ => return Err(wrong("an address begins with https:// or http://")),
    };
    let rest = rest.split('#').next().unwrap_or(rest);
    let end = rest.find(['/', '?', '\\']).unwrap_or(rest.len());
    let (place, path) = rest.split_at(end);
    // No name and password in it: `https://bank.com@evil.com` leads to evil.com.
    if place.contains('@') { return Err("an address has no name and password: use a header `Authorization`".to_string()); }
    let (host, port) = match place.rsplit_once(':') {
        Some((h, p)) if !p.ends_with(']') => (h, p.parse().map_err(|_| wrong("not a port"))?),
        _ => (place, if safe { 443 } else { 80 }),
    };
    if host.is_empty() || path.starts_with('\\') { return Err(wrong("no host in the address")); }
    Ok(SmpUrl { safe, host, port, path })
}
// The nearest text with so many decimals, and in the middle between two the one with an even last digit, as `{:.2}` of
// Rust. That takes only 65535 of them, and an `f64` has zeros from the 1075th on.
fn __smp_to_fixed(x: f64, decimals: usize) -> String {
    let mut out = format!("{:.*}", decimals.min(1100), x);
    if x.is_finite() { out.extend((1100..decimals).map(|_| '0')); }
    out
}
fn __smp_fill(s: &str, width: usize, fill: &str) -> String { fill.chars().cycle().take(width.saturating_sub(s.chars().count())).collect() }
fn __smp_pad_left(s: &str, width: usize, fill: &str) -> String { __smp_fill(s, width, fill) + s }
fn __smp_pad_right(s: &str, width: usize, fill: &str) -> String { s.to_string() + &__smp_fill(s, width, fill) }
// For one part of an address, so `/`, `?`, `&` and `=` are written as well.
fn __smp_url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(b as char); } else { out.push_str(&format!("%{:02X}", b)); }
    }
    out
}
// Where `to` leads from `url`.
fn __smp_url_from(url: &str, to: &str) -> String {
    let scheme = url.find("://").map_or(0, |i| i + 3);
    let top = url[scheme..].find(['/', '?', '#']).map_or(url.len(), |i| scheme + i);
    let path = &url[..url[top..].find(['?', '#']).map_or(url.len(), |i| top + i)];
    let folder = path[top..].rfind('/').map_or(format!("{}/", &url[..top]), |i| path[..=top + i].to_string());
    if to.contains("://") { to.to_string() }
    else if to.starts_with("//") { format!("{}{}", &url[..scheme - 2], to) }
    else if to.starts_with('/') { format!("{}{}", &url[..top], to) }
    else if to.starts_with('?') { format!("{}{}", path, to) }
    else { folder + to }
}
fn __smp_check_request(r: &HttpRequest) -> Result<(), String> {
    if r.method.is_empty() || !r.method.bytes().all(|b| b.is_ascii_uppercase()) || r.method == "CONNECT" { return Err(format!("not a method: {:?}", r.method)); }
    for h in &r.headers {
        let name = h.split_once(':').map_or("", |(n, _)| n);
        // A line end would begin another header.
        let fine = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) && h.bytes().all(|b| (0x20..0x7f).contains(&b));
        if !fine { return Err(format!("a header is `Name: value`, in ASCII and without a line end: {:?}", name)); }
        if ["content-length", "transfer-encoding", "host", "connection"].iter().any(|n| name.eq_ignore_ascii_case(n)) { return Err(format!("this header is made for you: {}", name)); }
    }
    Ok(())
}
fn __smp_send(mut r: HttpRequest) -> Result<HttpReply, String> {
    // Where there is no network there may be no clock either.
    let began = cfg!(any(unix, windows)).then(std::time::Instant::now);
    for _ in 0..=10 {
        __smp_check_request(&r)?;
        let spent = began.map_or(0, |b| b.elapsed().as_millis());
        let left = (r.seconds as u128 * 1000).saturating_sub(spent).clamp(1, i32::MAX as u128) as i32;
        let got = __smp_answer(&r, left)?;
        let to = if matches!(got.code, 301 | 302 | 303 | 307 | 308) { __smp_header(&got.headers, "location") } else { None };
        let Some(to) = to else { return Ok(got) };
        let to = __smp_url_from(&r.url, to);
        let (a, b) = (__smp_url(&r.url)?, __smp_url(&to)?);
        if a.safe && !b.safe { return Err(format!("the address leads from https to http: {}", __smp_shown(&r.url))); }
        // Another server must not get what was meant for this one.
        let other = !a.host.eq_ignore_ascii_case(b.host) || a.port != b.port;
        let as_get = got.code == 303 && r.method != "HEAD" || matches!(got.code, 301 | 302) && r.method == "POST";
        let of = |h: &str, names: &[&str]| h.split_once(':').is_some_and(|(n, _)| names.iter().any(|x| n.eq_ignore_ascii_case(x)));
        r.headers.retain(|h| !(other && of(h, &["authorization", "cookie"]) || as_get && of(h, &["content-type"])));
        if as_get {
            r.method = "GET".to_string();
            r.body = Vec::new();
        }
        r.url = to;
    }
    Err(format!("the address leads on more than 10 times: {}", __smp_shown(&r.url)))
}
fn __smp_answer(r: &HttpRequest, ms: i32) -> Result<HttpReply, String> { if __smp_in_test() { __smp_test_answer(r) } else { __smp_http(r, ms) } }
fn __smp_test_answer(r: &HttpRequest) -> Result<HttpReply, String> {
    __smp_url(&r.url)?;
    let mut w = __smp_world();
    w.requests.push(r.clone());
    __smp_next(&mut w.replies, &r.url).unwrap_or_else(|| Err(format!("this test has no answer for {}: give one with `dst_reply`", r.url)))
}
// The headers that every request has, unless the program says something else.
fn __smp_all_headers(r: &HttpRequest) -> Vec<String> {
    let mut all = r.headers.clone();
    for (name, value) in [("Accept", "*/*"), ("User-Agent", "schrimp")] {
        if __smp_header(&all, name).is_none() { all.push(format!("{}: {}", name, value)); }
    }
    all
}
fn dst_net() -> Net { Net }
fn dst_reply(url: &str, reply: HttpReply) { __smp_world().replies.push((url.to_string(), Ok(reply))); }
fn dst_no_reply(url: &str, why: &str) { __smp_world().replies.push((url.to_string(), Err(format!("{}: {}", why, __smp_shown(url))))); }
fn dst_requests() -> Vec<HttpRequest> { __smp_world().requests.clone() }

// The connection is that of the system, with its certificates and its updates: WinHTTP on Windows, libcurl elsewhere.
fn __smp_no_answer(why: &str, r: &HttpRequest) -> String { format!("{}: {}", why, __smp_shown(&r.url)) }
fn __smp_too_large(r: &HttpRequest) -> String { __smp_no_answer(&format!("the answer has more than {} bytes", r.most), r) }
#[cfg(not(any(unix, windows)))] fn __smp_http(r: &HttpRequest, _ms: i32) -> Result<HttpReply, String> { Err(__smp_no_answer("there is no network here", r)) }
#[cfg(unix)]
struct SmpCurl {
    init: unsafe extern "C" fn() -> *mut std::ffi::c_void,
    set: unsafe extern "C" fn(*mut std::ffi::c_void, std::ffi::c_int, ...) -> std::ffi::c_int,
    perform: unsafe extern "C" fn(*mut std::ffi::c_void) -> std::ffi::c_int,
    info: unsafe extern "C" fn(*mut std::ffi::c_void, std::ffi::c_int, ...) -> std::ffi::c_int,
    cleanup: unsafe extern "C" fn(*mut std::ffi::c_void),
    append: unsafe extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char) -> *mut std::ffi::c_void,
    free_all: unsafe extern "C" fn(*mut std::ffi::c_void),
}
#[cfg(unix)]
fn __smp_curl() -> Option<&'static SmpCurl> {
    use std::ffi::{c_char, c_int, c_long, c_void};
    use std::mem::transmute;
    unsafe extern "C" {
        fn dlopen(name: *const c_char, how: c_int) -> *mut c_void;
        fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    static CURL: std::sync::OnceLock<Option<SmpCurl>> = std::sync::OnceLock::new();
    CURL.get_or_init(|| {
        let names = [c"/usr/lib/libcurl.4.dylib", c"libcurl.so.4", c"libcurl-gnutls.so.4"];
        // 2: every name of the library is looked up now.
        let lib = names.iter().map(|n| unsafe { dlopen(n.as_ptr(), 2) }).find(|l| !l.is_null())?;
        let get = |name: &std::ffi::CStr| Some(unsafe { dlsym(lib, name.as_ptr()) }).filter(|f| !f.is_null());
        // The types are those of curl.h, which have not changed since libcurl 7.
        unsafe {
            let global_init = transmute::<*mut c_void, unsafe extern "C" fn(c_long) -> c_int>(get(c"curl_global_init")?);
            if global_init(3) != 0 { return None; }
            Some(SmpCurl {
                init: transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(get(c"curl_easy_init")?),
                set: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int>(get(c"curl_easy_setopt")?),
                perform: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> c_int>(get(c"curl_easy_perform")?),
                info: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int>(get(c"curl_easy_getinfo")?),
                cleanup: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(get(c"curl_easy_cleanup")?),
                append: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>(get(c"curl_slist_append")?),
                free_all: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(get(c"curl_slist_free_all")?),
            })
        }
    }).as_ref()
}
#[cfg(unix)]
struct SmpTaken { data: Vec<u8>, most: usize, full: bool }
#[cfg(unix)]
unsafe extern "C" fn __smp_curl_takes(from: *const u8, size: usize, n: usize, to: *mut std::ffi::c_void) -> usize {
    // libcurl hands back the pointer that came with this function, and `n` bytes.
    let (to, part) = unsafe { (&mut *to.cast::<SmpTaken>(), std::slice::from_raw_parts(from, size * n)) };
    to.full = part.len() > to.most - to.data.len();
    if to.full { return 0; }
    to.data.extend_from_slice(part);
    part.len()
}
#[cfg(unix)]
fn __smp_http(r: &HttpRequest, ms: i32) -> Result<HttpReply, String> {
    use std::ffi::{c_int, c_long, c_void, CString};
    __smp_url(&r.url)?;
    let Some(curl) = __smp_curl() else { return Err(__smp_no_answer("the network needs libcurl, install `curl`", r)) };
    let text = |s: &str| CString::new(s).map_err(|_| __smp_no_answer("a zero byte in the request", r));
    let (url, method) = (text(&r.url)?, text(&r.method)?);
    // libcurl adds these two by itself, and nobody asked for them.
    let mut lines = __smp_all_headers(r);
    lines.push("Expect:".to_string());
    if __smp_header(&lines, "Content-Type").is_none() { lines.push("Content-Type:".to_string()); }
    // `Name:` alone would take a header away. `Name;` sends an empty one.
    let lines = lines.iter().enumerate().map(|(i, h)| match h.split_once(':') { Some((n, v)) if v.trim().is_empty() && i < r.headers.len() => text(&format!("{};", n)), _ => text(h) }).collect::<Result<Vec<_>, _>>()?;
    let mut head = SmpTaken { data: Vec::new(), most: 1_000_000, full: false };
    let mut body = SmpTaken { data: Vec::new(), most: r.most, full: false };
    let mut code: c_long = 0;
    let takes: unsafe extern "C" fn(*const u8, usize, usize, *mut c_void) -> usize = __smp_curl_takes;
    // Every pointer lives until `cleanup`. A number is a `long` and a size an `i64`, as curl.h wants it.
    let done = unsafe {
        let h = (curl.init)();
        if h.is_null() { return Err(__smp_no_answer("no memory for a connection", r)); }
        let list = lines.iter().fold(std::ptr::null_mut(), |list, l| (curl.append)(list, l.as_ptr()));
        let number = |option: c_int, x: c_long| { (curl.set)(h, option, x); };
        (curl.set)(h, 10002, url.as_ptr());
        (curl.set)(h, 10023, list);
        (curl.set)(h, 20011, takes);
        (curl.set)(h, 10001, (&raw mut body).cast::<c_void>());
        (curl.set)(h, 20079, takes);
        (curl.set)(h, 10029, (&raw mut head).cast::<c_void>());
        // No signals, only http and https, and the time for all of it.
        number(99, 1);
        number(181, 3);
        number(155, ms as c_long);
        if r.method == "HEAD" { number(44, 1); }
        else if r.method != "GET" || !r.body.is_empty() {
            (curl.set)(h, 30120, r.body.len() as i64);
            (curl.set)(h, 10015, r.body.as_ptr());
            (curl.set)(h, 10036, method.as_ptr());
        }
        let done = (curl.perform)(h);
        (curl.info)(h, 0x200002, &raw mut code);
        (curl.cleanup)(h);
        (curl.free_all)(list);
        done
    };
    if body.full || head.full { return Err(__smp_too_large(r)); }
    match done {
        0 => Ok(HttpReply { code: code as u32, headers: __smp_header_lines(&head.data), body: body.data }),
        5 | 6 => Err(__smp_no_answer("no such host", r)),
        7 => Err(__smp_no_answer("cannot connect", r)),
        28 => Err(__smp_no_answer("no answer in time", r)),
        35 | 51 | 53 | 54 | 58 | 59 | 60 | 64 | 66 | 77 | 80 | 82 | 83 | 90 | 91 => Err(__smp_no_answer("no safe connection, the certificate may be wrong", r)),
        _ => Err(__smp_no_answer("the connection broke", r)),
    }
}
// Of several answers the last: `100 Continue` comes before the one that counts.
fn __smp_header_lines(head: &[u8]) -> Vec<String> {
    let head = String::from_utf8_lossy(head);
    let mut out = Vec::new();
    for l in head.lines() {
        if l.starts_with("HTTP/") { out.clear(); } else if l.contains(':') { out.push(l.trim_end().to_string()); }
    }
    out
}
#[cfg(windows)]
struct SmpWinHttp {
    open: unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> *mut std::ffi::c_void,
    connect: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, u16, u32) -> *mut std::ffi::c_void,
    request: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, *const u16, *const u16, *const u16, *const *const u16, u32) -> *mut std::ffi::c_void,
    times: unsafe extern "system" fn(*mut std::ffi::c_void, i32, i32, i32, i32) -> i32,
    option: unsafe extern "system" fn(*mut std::ffi::c_void, u32, *const std::ffi::c_void, u32) -> i32,
    send: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, u32, *const std::ffi::c_void, u32, u32, usize) -> i32,
    receive: unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> i32,
    headers: unsafe extern "system" fn(*mut std::ffi::c_void, u32, *const u16, *mut std::ffi::c_void, *mut u32, *mut u32) -> i32,
    ready: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u32) -> i32,
    read: unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, u32, *mut u32) -> i32,
    close: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
}
#[cfg(windows)]
fn __smp_winhttp() -> Option<&'static SmpWinHttp> {
    use std::ffi::c_void;
    use std::mem::transmute;
    type H = *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: H, how: u32) -> H;
        fn GetProcAddress(lib: H, name: *const std::ffi::c_char) -> H;
    }
    static LIB: std::sync::OnceLock<Option<SmpWinHttp>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        let name: Vec<u16> = "winhttp.dll\0".encode_utf16().collect();
        // 0x800: only from the folder of the system.
        let lib = Some(unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), 0x800) }).filter(|l| !l.is_null())?;
        let get = |name: &std::ffi::CStr| Some(unsafe { GetProcAddress(lib, name.as_ptr()) }).filter(|f| !f.is_null());
        // The types are those of winhttp.h.
        unsafe {
            Some(SmpWinHttp {
                open: transmute::<H, unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> H>(get(c"WinHttpOpen")?),
                connect: transmute::<H, unsafe extern "system" fn(H, *const u16, u16, u32) -> H>(get(c"WinHttpConnect")?),
                request: transmute::<H, unsafe extern "system" fn(H, *const u16, *const u16, *const u16, *const u16, *const *const u16, u32) -> H>(get(c"WinHttpOpenRequest")?),
                times: transmute::<H, unsafe extern "system" fn(H, i32, i32, i32, i32) -> i32>(get(c"WinHttpSetTimeouts")?),
                option: transmute::<H, unsafe extern "system" fn(H, u32, *const c_void, u32) -> i32>(get(c"WinHttpSetOption")?),
                send: transmute::<H, unsafe extern "system" fn(H, *const u16, u32, *const c_void, u32, u32, usize) -> i32>(get(c"WinHttpSendRequest")?),
                receive: transmute::<H, unsafe extern "system" fn(H, H) -> i32>(get(c"WinHttpReceiveResponse")?),
                headers: transmute::<H, unsafe extern "system" fn(H, u32, *const u16, H, *mut u32, *mut u32) -> i32>(get(c"WinHttpQueryHeaders")?),
                ready: transmute::<H, unsafe extern "system" fn(H, *mut u32) -> i32>(get(c"WinHttpQueryDataAvailable")?),
                read: transmute::<H, unsafe extern "system" fn(H, H, u32, *mut u32) -> i32>(get(c"WinHttpReadData")?),
                close: transmute::<H, unsafe extern "system" fn(H) -> i32>(get(c"WinHttpCloseHandle")?),
            })
        }
    }).as_ref()
}
#[cfg(windows)]
struct SmpHandle(*mut std::ffi::c_void, &'static SmpWinHttp);
#[cfg(windows)]
impl Drop for SmpHandle { fn drop(&mut self) { unsafe { (self.1.close)(self.0); } } }
// WinHTTP looks at its clock every 4 seconds, so the time limit is kept here. The thread ends by itself soon after.
#[cfg(windows)]
fn __smp_http(r: &HttpRequest, ms: i32) -> Result<HttpReply, String> {
    let (to, from) = std::sync::mpsc::channel();
    let asked = r.clone();
    let started = std::thread::Builder::new().spawn(move || { let _ = to.send(__smp_winhttp_asks(&asked, ms)); });
    if started.is_err() { return Err(__smp_no_answer("no memory for a connection", r)); }
    match from.recv_timeout(std::time::Duration::from_millis(ms as u64)) {
        Ok(answer) => answer,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(__smp_no_answer("no answer in time", r)),
        Err(_) => Err(__smp_no_answer("the connection broke", r)),
    }
}
#[cfg(windows)]
fn __smp_winhttp_asks(r: &HttpRequest, ms: i32) -> Result<HttpReply, String> {
    use std::ptr::{null, null_mut};
    let at = __smp_url(&r.url)?;
    let Some(lib) = __smp_winhttp() else { return Err(__smp_no_answer("this Windows has no WinHTTP", r)) };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let failed = || {
        let why = match std::io::Error::last_os_error().raw_os_error() {
            Some(12007) => "no such host",
            Some(12029) => "cannot connect",
            Some(12002) => "no answer in time",
            Some(12037 | 12038 | 12044 | 12045 | 12055 | 12057 | 12157 | 12169 | 12170 | 12175 | 12179 | 12185) => "no safe connection, the certificate may be wrong",
            _ => "the connection broke",
        };
        __smp_no_answer(why, r)
    };
    let handle = |h: *mut std::ffi::c_void| if h.is_null() { Err(failed()) } else { Ok(SmpHandle(h, lib)) };
    let is = |ok: i32| if ok == 0 { Err(failed()) } else { Ok(()) };
    let path = if at.path.starts_with('/') { at.path.to_string() } else { format!("/{}", at.path) };
    let (host, path, method) = (wide(at.host), wide(&path), wide(&r.method));
    let headers = wide(&(__smp_all_headers(r).join("\r\n") + "\r\n"));
    let Ok(size) = u32::try_from(r.body.len()) else { return Err(__smp_no_answer("more than 4 GB to send", r)) };
    let (mut head, mut body) = (Vec::<u16>::new(), Vec::<u8>::new());
    // The handles close in the other order, the request first. Every text and buffer lives longer than its call.
    unsafe {
        // 4: the proxy that the user has set, if any.
        let session = handle((lib.open)(null(), 4, null(), null(), 0))?;
        is((lib.times)(session.0, ms, ms, ms, ms))?;
        let connection = handle((lib.connect)(session.0, host.as_ptr(), at.port, 0))?;
        // The path goes out as it is, and for https with TLS.
        let request = handle((lib.request)(connection.0, method.as_ptr(), path.as_ptr(), null(), null(), null(), if at.safe { 0x800040 } else { 0x40 }))?;
        // No cookies, no following of addresses, no passwords of Windows. And the time until the headers are there.
        let none_of_these = 7u32;
        is((lib.option)(request.0, 63, (&raw const none_of_these).cast(), 4))?;
        is((lib.option)(request.0, 7, (&raw const ms).cast(), 4))?;
        is((lib.send)(request.0, headers.as_ptr(), headers.len() as u32 - 1, r.body.as_ptr().cast(), size, size, 0))?;
        is((lib.receive)(request.0, null_mut()))?;
        // 22: all lines of the head. The first call says how long it is.
        let mut bytes = 0u32;
        (lib.headers)(request.0, 22, null(), null_mut(), &raw mut bytes, null_mut());
        head.resize(bytes as usize / 2 + 1, 0);
        is((lib.headers)(request.0, 22, null(), head.as_mut_ptr().cast(), &raw mut bytes, null_mut()))?;
        head.truncate(bytes as usize / 2);
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now()).as_millis() as i32;
            if left == 0 { return Err(__smp_no_answer("no answer in time", r)); }
            is((lib.times)(request.0, left, left, left, left))?;
            let mut n = 0u32;
            is((lib.ready)(request.0, &raw mut n))?;
            if n == 0 { break; }
            if n as usize > r.most - body.len() { return Err(__smp_too_large(r)); }
            let from = body.len();
            body.resize(from + n as usize, 0);
            is((lib.read)(request.0, body[from..].as_mut_ptr().cast(), n, &raw mut n))?;
            body.truncate(from + n as usize);
        }
    }
    let head = String::from_utf16_lossy(&head);
    let code = head.split(' ').nth(1).and_then(|c| c.get(..3)?.parse().ok()).unwrap_or(0);
    let headers = __smp_header_lines(head.as_bytes());
    // WinHTTP says nothing when the connection ends before the answer does.
    let size = if r.method == "HEAD" || matches!(code, 204 | 304) || __smp_header(&headers, "Transfer-Encoding").is_some() { None } else { __smp_header(&headers, "Content-Length") };
    if size.and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n != body.len()) { return Err(__smp_no_answer("the connection broke", r)); }
    Ok(HttpReply { code, headers, body })
}

// Arguments, input and output.
impl Io { pub fn args(&self) -> Vec<String> { if __smp_in_test() { __smp_world().args.clone() } else { std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect() } } }
impl Io { pub fn read_line(&self) -> Result<Option<String>, String> { if __smp_in_test() { __smp_line(&mut __smp_world().input) } else { __smp_line(&mut std::io::stdin().lock()) } } }
impl Io { pub fn read_all(&self) -> Result<String, String> { if __smp_in_test() { __smp_all(&mut __smp_world().input) } else { __smp_all(&mut std::io::stdin().lock()) } } }
impl Io { pub fn print(&self, text: &str) { if __smp_in_test() { __smp_world().out.push_str(text) } else { __smp_out(text) } } }
impl Io { pub fn println(&self, text: &str) { self.print(&[text, "\n"].concat()) } }
impl Io { pub fn eprint(&self, text: &str) { if __smp_in_test() { __smp_world().err.push_str(text) } else { drop(std::io::Write::write_all(&mut std::io::stderr(), text.as_bytes())) } } }
impl Io { pub fn eprintln(&self, text: &str) { self.eprint(&[text, "\n"].concat()) } }
fn __smp_line(from: &mut impl std::io::BufRead) -> Result<Option<String>, String> {
    let mut line = Vec::new();
    let n = from.read_until(b'\n', &mut line).map_err(|e| format!("cannot read the input: {}", e))?;
    if n == 0 { return Ok(None); }
    if line.ends_with(b"\n") { line.pop(); if line.ends_with(b"\r") { line.pop(); } }
    __smp_input_text(line).map(Some)
}
fn __smp_all(from: &mut impl std::io::Read) -> Result<String, String> {
    let mut all = Vec::new();
    from.read_to_end(&mut all).map_err(|e| format!("cannot read the input: {}", e))?;
    __smp_input_text(all)
}
fn __smp_input_text(b: Vec<u8>) -> Result<String, String> { String::from_utf8(b).map_err(|_| "the input is not a text in UTF-8".to_string()) }
// Written at once, also without a line end: a question has to be there before the answer.
fn __smp_out(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if let Err(e) = out.write_all(text.as_bytes()).and_then(|()| out.flush()) { __smp_no_output(e) }
}
#[cold] fn __smp_no_output(e: std::io::Error) -> ! {
    // Nobody reads any more, as in `tool | head`: a program just ends. Some programs read through a socket, and for one
    // that is just being closed macOS says `NotConnected`.
    let gone = matches!(e.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::NotConnected);
    if __smp_is_program() && gone { std::process::exit(0) }
    panic!("cannot write the output: {}", e)
}
fn __smp_exit(code: i32) -> ! { std::process::exit(if (0..=255).contains(&code) { code } else { 255 }) }
fn __smp_failed(why: &str) -> ! { eprintln!("error: {}", why); std::process::exit(1) }
// `Rng` gives other numbers in every run of a program. They are not good enough for keys and passwords.
fn __smp_seed_from_system() {
    use std::hash::BuildHasher;
    SCHRIMP_DST_RNG_STATE.store(std::hash::RandomState::new().hash_one(0u64), std::sync::atomic::Ordering::Relaxed);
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
// For an access that every iteration makes: a last index that does not fit is a trap that is sure to come.
#[inline(always)] fn __smp_must_index<T: SmpInt>(last: SmpWide, of_type: T, len: usize, slice: &str) { if !__smp_index_fits(last, of_type, len) { __smp_loop_index(slice, last, len) } }
// For neighbours like `xs[p]`, `xs[p + 1]` and `xs[p + 2]`, of which the last is sure to come: `at + more` is an index and fits in the type of `at`, which is never negative.
#[inline(always)] fn __smp_must_near<T: SmpInt>(at: T, more: usize, len: usize) {
    let end = if len as u128 > T::LIMITS.1 as u128 { (T::LIMITS.1 as usize).wrapping_add(1) } else { len };
    // The room is the same for every `at`, so a loop computes it once.
    if at.exact() as u128 >= end.saturating_sub(more) as u128 { __smp_not_near(at.exact(), more, len) }
}
#[cold] #[inline(never)] fn __smp_not_near(at: i128, more: usize, len: usize) -> ! { panic!("index out of bounds: the len is {} but the index is {}", len, at + more as i128) }
#[inline(always)] fn __smp_must_fit<T: SmpInt>(last: SmpWide, of_type: T) { if !__smp_value_fits(last, 0, of_type) { __smp_overflow("compute an index") } }
#[cold] #[inline(never)] fn __smp_loop_index(slice: &str, last: SmpWide, len: usize) -> ! { panic!("index out of bounds: the loop goes up to `{}[{}]` but the length is {}", slice, last, len) }
// The same for an index of `plus - minus`; a side of `SMP_WIDE_MAX` stands for a value that is not known.
#[inline(always)] fn __smp_index_within<T: SmpInt>(plus: SmpWide, minus: SmpWide, of_type: T, len: usize) -> bool { __smp_value_fits(plus, minus, of_type) && plus < len as SmpWide + minus }
#[inline(always)] fn __smp_value_fits<T: SmpInt>(plus: SmpWide, minus: SmpWide, _of_type: T) -> bool { plus < SMP_WIDE_MAX && minus < SMP_WIDE_MAX && plus <= T::MAX_WIDE + minus }
#[inline(always)] fn __smp_not_below(plus: SmpWide, minus: SmpWide) -> bool { plus < SMP_WIDE_MAX && plus >= minus }
// `x as usize`, with every value a 32-bit `usize` cannot hold sent to one that is out of any bounds.
#[inline(always)] fn __smp_usize<T: SmpInt>(x: T) -> usize {
    if std::mem::size_of::<T>() > std::mem::size_of::<usize>() { usize::try_from(x.exact()).unwrap_or(usize::MAX) } else { x.exact() as usize }
}

// Running totals: does `acc` stay in its type when every iteration changes it by `lo..=hi`?
#[inline(always)] fn __smp_sum_fits<T: SmpInt, I: SmpInt>(acc: T, from: I, end: I, inclusive: bool, lo: i128, hi: i128) -> bool {
    let n = (end.exact() - from.exact() + inclusive as i128).max(0);
    acc.exact() + n * hi <= T::LIMITS.1 && acc.exact() + n * lo >= T::LIMITS.0
}
// The same for every number of a list, where each iteration changes one of them. Looking at a list is only worth it
// before a loop that is longer.
#[inline(always)] fn __smp_counts_fit<T: SmpInt + Ord, I: SmpInt>(xs: &[T], from: I, end: I, inclusive: bool, lo: i128, hi: i128) -> bool {
    let n = end.exact() - from.exact() + inclusive as i128;
    let Some(&first) = xs.first() else { return true };
    n / 2 >= xs.len() as i128
        && (hi == 0 || xs.iter().fold(first, |m, x| m.max(*x)).exact() + n * hi <= T::LIMITS.1)
        && (lo == 0 || xs.iter().fold(first, |m, x| m.min(*x)).exact() + n * lo >= T::LIMITS.0)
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
#[inline(always)] fn __smp_sum<T: SmpNum + std::ops::Add<Output = T> + std::iter::Sum + Copy, B: std::borrow::Borrow<T>>(it: impl Iterator<Item = B>) -> T { it.fold(std::iter::empty::<T>().sum(), |a, b| __smp_add(a, *b.borrow())) }
#[inline(always)] fn __smp_product<T: SmpNum + std::ops::Mul<Output = T> + std::iter::Product + Copy, B: std::borrow::Borrow<T>>(it: impl Iterator<Item = B>) -> T { it.fold(std::iter::empty::<T>().product(), |a, b| __smp_mul(a, *b.borrow())) }
#[inline(always)] fn __smp_neg<T: SmpNeg + std::ops::Neg<Output = T>>(a: T) -> T { __smp_neg_ok(&a); -a }

// Iterators and lists of floats, which have no order for Rust. As with `a.min(b)`, a NaN counts only if there is nothing else.
#[inline(always)] fn __smp_least<T: PartialOrd + Copy>(it: impl Iterator<Item = T>) -> Option<T> { it.reduce(|a, b| if b < a || a.partial_cmp(&a).is_none() { b } else { a }) }
#[inline(always)] fn __smp_most<T: PartialOrd + Copy>(it: impl Iterator<Item = T>) -> Option<T> { it.reduce(|a, b| if b > a || a.partial_cmp(&a).is_none() { b } else { a }) }
trait SmpTotal { fn total(&self, o: &Self) -> std::cmp::Ordering; }
impl SmpTotal for f32 { #[inline(always)] fn total(&self, o: &f32) -> std::cmp::Ordering { self.total_cmp(o) } }
impl SmpTotal for f64 { #[inline(always)] fn total(&self, o: &f64) -> std::cmp::Ordering { self.total_cmp(o) } }
fn __smp_sort_by_float<T, K: SmpTotal>(xs: &mut [T], mut key: impl FnMut(&T) -> K) { xs.sort_by(|a, b| key(a).total(&key(b))) }
// The argument of `u32::from_le_bytes(xs[0..4])`.
#[inline(always)] fn __smp_bytes<const N: usize>(b: &[u8]) -> [u8; N] { b.try_into().unwrap_or_else(|_| __smp_bytes_count(N, b.len())) }
#[cold] #[inline(never)] fn __smp_bytes_count(want: usize, len: usize) -> ! { panic!("the number is made of {} bytes, but the slice has {}", want, len) }

// A look at the numbers of a loop before it runs (`measured_loops.rs`): between which bounds they stay, as
// `f64`. Whole numbers below 2^53 are exact there and larger ones are rounded outwards, so a span may be
// too wide but never too narrow. No number of a program is near 1e150, and without anything beyond it no
// result is infinite or NaN.
#[derive(Clone, Copy)] struct SmpSpan { lo: f64, hi: f64 }
impl SmpSpan {
    #[inline(always)] fn new(lo: f64, hi: f64) -> SmpSpan {
        let slack = |x: f64| if x.abs() < 9007199254740992.0 { 0.0 } else { x.abs() * f64::EPSILON };
        SmpSpan { lo: (lo - slack(lo)).max(-1e150), hi: (hi + slack(hi)).min(1e150) }
    }
    #[inline(always)] fn add(self, o: SmpSpan) -> SmpSpan { SmpSpan::new(self.lo + o.lo, self.hi + o.hi) }
    #[inline(always)] fn sub(self, o: SmpSpan) -> SmpSpan { SmpSpan::new(self.lo - o.hi, self.hi - o.lo) }
    #[inline(always)] fn mul(self, o: SmpSpan) -> SmpSpan {
        let (a, b, c, d) = (self.lo * o.lo, self.lo * o.hi, self.hi * o.lo, self.hi * o.hi);
        SmpSpan::new(a.min(b).min(c.min(d)), a.max(b).max(c.max(d)))
    }
    #[inline(always)] fn neg(self) -> SmpSpan { SmpSpan { lo: -self.hi, hi: -self.lo } }
    #[inline(always)] fn abs(self) -> SmpSpan { SmpSpan { lo: self.lo.max(-self.hi).max(0.0), hi: self.hi.max(-self.lo) } }
    #[inline(always)] fn join(self, o: SmpSpan) -> SmpSpan { SmpSpan { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) } }
    #[inline(always)] fn clip(self, o: SmpSpan) -> SmpSpan { SmpSpan { lo: self.lo.max(o.lo), hi: self.hi.min(o.hi) } }
    #[inline(always)] fn cast<T: SmpWhole>(self) -> SmpSpan { if self.fits::<T>() { self } else { SmpSpan::new(T::LEAST, T::MOST) } }
    // This total after any of the iterations in a block, each of which adds something between zero and `change`.
    #[inline(always)] fn total(self, change: SmpSpan) -> SmpSpan { self.add(change.mul(SmpSpan::new(0.0, SMP_BLOCK as f64))) }
    #[inline(always)] fn fits<T: SmpWhole>(self) -> bool { self.lo >= T::LEAST && self.hi <= T::MOST }
    #[inline(always)] fn above_min<T: SmpWhole>(self) -> bool { self.lo >= T::LEAST }
    #[inline(always)] fn below_max<T: SmpWhole>(self) -> bool { self.hi <= T::MOST }
}
// A loop that looks at its elements runs in blocks of this many iterations. A shorter one is not worth a look.
const SMP_BLOCK: u32 = 512;
const SMP_WORTH: u32 = 32;
trait SmpWhole: Copy { const LEAST: f64; const MOST: f64; fn whole(self) -> f64; fn long_enough(self, end: Self) -> bool; fn block_end(self, end: Self, most: u64) -> Self; fn rounds(self, end: Self) -> u64; fn steps_end(self, end: Self, of: u64, least: u64) -> Self; }
// `MOST` is the largest `f64` that is not above the largest number of the type.
macro_rules! __smp_whole { ($($t:ident $u:ident)*) => { $(impl SmpWhole for $t {
    const LEAST: f64 = $t::MIN as f64; const MOST: f64 = ($t::MAX - (($t::MAX as u128) >> 53) as $t) as f64;
    #[inline(always)] fn whole(self) -> f64 { self as f64 }
    #[inline(always)] fn long_enough(self, end: Self) -> bool { self < end && end.wrapping_sub(self) as $u as u64 >= SMP_WORTH as u64 }
    #[inline(always)] fn block_end(self, end: Self, most: u64) -> Self { if end.wrapping_sub(self) as $u as u64 > most { self.wrapping_add(most as $t) } else { end } }
    #[inline(always)] fn rounds(self, end: Self) -> u64 { if self < end { end.wrapping_sub(self) as $u as u64 } else { 0 } }
    #[inline(always)] fn steps_end(self, end: Self, of: u64, least: u64) -> Self {
        let rounds = self.rounds(end);
        if rounds >= least { end - (rounds % of) as $t } else { self }
    }
})* } }
__smp_whole! { i8 u8 i16 u16 i32 u32 i64 u64 isize usize u8 u8 u16 u16 u32 u32 u64 u64 usize usize }
#[inline(always)] fn __smp_long_enough<T: SmpWhole>(from: T, end: T) -> bool { from.long_enough(end) }
#[inline(always)] fn __smp_block_end<T: SmpWhole>(from: T, end: T) -> T { from.block_end(end, SMP_BLOCK as u64) }
// The end of a block of at most `most` iterations. `from` is before `end`.
#[inline(always)] fn __smp_block_of<T: SmpWhole>(from: T, end: T, most: u64) -> T { from.block_end(end, most) }
// How many iterations a loop has.
#[inline(always)] fn __smp_rounds<T: SmpWhole>(from: T, end: T) -> u64 { from.rounds(end) }
// Where the last whole step of `of` iterations ends: at `from` if there are fewer than `least` iterations.
#[inline(always)] fn __smp_steps_end<T: SmpWhole>(from: T, end: T, of: u64, least: u64) -> T { from.steps_end(end, of, least) }
// The largest or smallest of the lanes that a loop kept. It is not sure when it is a zero and there are zeros of both
// signs: which of them came first or last is not known here.
#[inline(always)] fn __smp_limit<T: Copy + PartialOrd + Into<f64>>(lanes: &[T], largest: bool, sure: &mut bool) -> T {
    let mut m = lanes[0];
    for x in lanes { if if largest { *x > m } else { *x < m } { m = *x; } }
    let zero: f64 = m.into();
    *sure &= zero != 0.0 || lanes.iter().all(|x| { let x: f64 = (*x).into(); x != 0.0 || x.to_bits() == zero.to_bits() });
    m
}
#[inline(always)] fn __smp_fixed<T: SmpWhole>(x: T) -> SmpSpan { SmpSpan::new(x.whole(), x.whole()) }
#[inline(always)] fn __smp_loop_span<T: SmpWhole>(from: T, end: T) -> SmpSpan { SmpSpan::new(from.whole(), end.whole() - 1.0) }
// The elements a block reads. Vectors of 64-bit numbers have no minimum on most targets, so there `most`
// collects the bits in use: of the number itself, or of where a signed one changes from sign to value.
struct SmpSeen<T> { least: T, most: T }
trait SmpMeasure: Copy { fn unseen() -> SmpSeen<Self>; fn see(self, s: &mut SmpSeen<Self>); fn span(s: &SmpSeen<Self>) -> SmpSpan; }
macro_rules! __smp_measure { ($($t:ident)*) => { $(impl SmpMeasure for $t {
    #[inline(always)] fn unseen() -> SmpSeen<Self> { SmpSeen { least: $t::MAX, most: $t::MIN } }
    #[inline(always)] fn see(self, s: &mut SmpSeen<Self>) { s.least = s.least.min(self); s.most = s.most.max(self); }
    #[inline(always)] fn span(s: &SmpSeen<Self>) -> SmpSpan { SmpSpan::new(s.least as f64, s.most as f64) }
})* } }
macro_rules! __smp_measure_bits { ($($t:ident, $x:ident: $bits:expr, $hi:ident: $lo:expr;)*) => { $(impl SmpMeasure for $t {
    #[inline(always)] fn unseen() -> SmpSeen<Self> { SmpSeen { least: 0, most: 0 } }
    #[inline(always)] fn see(self, s: &mut SmpSeen<Self>) { let $x = self; s.most |= $bits; }
    #[inline(always)] fn span(s: &SmpSeen<Self>) -> SmpSpan {
        if s.most == 0 { return SmpSpan::new(0.0, 0.0); }
        let $hi = $t::MAX >> s.most.leading_zeros();
        SmpSpan::new($lo as f64, $hi as f64)
    }
})* } }
__smp_measure! { i8 i16 i32 u8 u16 u32 }
__smp_measure_bits! { u64, x: x, hi: 0; i64, x: x ^ (x << 1), hi: !hi; }
#[cfg(target_pointer_width = "32")] __smp_measure! { isize usize }
#[cfg(not(target_pointer_width = "32"))] __smp_measure_bits! { usize, x: x, hi: 0; isize, x: x ^ (x << 1), hi: !hi; }
#[inline(always)] fn __smp_unseen<T: SmpMeasure>() -> SmpSeen<T> { T::unseen() }
#[inline(always)] fn __smp_see<T: SmpMeasure>(s: &mut SmpSeen<T>, x: T) { x.see(s) }
impl<T: SmpMeasure> SmpSeen<T> { #[inline(always)] fn span(&self) -> SmpSpan { T::span(self) } }

// What an extern "C" export checks before it builds a slice from a pointer and a length.
fn __smp_ffi_slice_ok<T>(ptr: usize, len: usize) -> bool {
    ptr != 0 && ptr % std::mem::align_of::<T>() == 0 && len <= (isize::MAX as usize) / std::mem::size_of::<T>().max(1)
}
fn __smp_ffi_disjoint<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    let (p, q) = (a as usize, b as usize);
    let (n, m) = (a_len.saturating_mul(std::mem::size_of::<A>()), b_len.saturating_mul(std::mem::size_of::<B>()));
    n == 0 || m == 0 || if p <= q { q - p >= n } else { p - q >= m }
}

// One NaN for all, and what `--dst` takes instead of the math library of the system.
fn smp_canon_f32(x: f32) -> f32 { if x.is_nan() { f32::from_bits(0x7fc0_0000) } else { x } }
fn smp_canon_f64(x: f64) -> f64 { if x.is_nan() { f64::from_bits(0x7ff8_0000_0000_0000) } else { x } }
fn __smp_det_f32(x: F32x4) -> f32 { smp_canon_f32(x.lane(0)) }
fn __smp_det_f64(x: F64x2) -> f64 { smp_canon_f64(x.lane(0)) }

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
fn min_i8(a: i8, b: i8) -> i8 { if a < b { a } else { b } }
fn max_i8(a: i8, b: i8) -> i8 { if a > b { a } else { b } }
fn clamp_i8(x: i8, lo: i8, hi: i8) -> i8 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_i16(a: i16, b: i16) -> i16 { if a < b { a } else { b } }
fn max_i16(a: i16, b: i16) -> i16 { if a > b { a } else { b } }
fn clamp_i16(x: i16, lo: i16, hi: i16) -> i16 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_i32(a: i32, b: i32) -> i32 { if a < b { a } else { b } }
fn max_i32(a: i32, b: i32) -> i32 { if a > b { a } else { b } }
fn clamp_i32(x: i32, lo: i32, hi: i32) -> i32 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_i64(a: i64, b: i64) -> i64 { if a < b { a } else { b } }
fn max_i64(a: i64, b: i64) -> i64 { if a > b { a } else { b } }
fn clamp_i64(x: i64, lo: i64, hi: i64) -> i64 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_isize(a: isize, b: isize) -> isize { if a < b { a } else { b } }
fn max_isize(a: isize, b: isize) -> isize { if a > b { a } else { b } }
fn clamp_isize(x: isize, lo: isize, hi: isize) -> isize { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_u8(a: u8, b: u8) -> u8 { if a < b { a } else { b } }
fn max_u8(a: u8, b: u8) -> u8 { if a > b { a } else { b } }
fn clamp_u8(x: u8, lo: u8, hi: u8) -> u8 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_u16(a: u16, b: u16) -> u16 { if a < b { a } else { b } }
fn max_u16(a: u16, b: u16) -> u16 { if a > b { a } else { b } }
fn clamp_u16(x: u16, lo: u16, hi: u16) -> u16 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_u32(a: u32, b: u32) -> u32 { if a < b { a } else { b } }
fn max_u32(a: u32, b: u32) -> u32 { if a > b { a } else { b } }
fn clamp_u32(x: u32, lo: u32, hi: u32) -> u32 { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_u64(a: u64, b: u64) -> u64 { if a < b { a } else { b } }
fn max_u64(a: u64, b: u64) -> u64 { if a > b { a } else { b } }
fn clamp_u64(x: u64, lo: u64, hi: u64) -> u64 { if x < lo { lo } else if x > hi { hi } else { x } }
// Loops of a few pixels are faster in 16 bits too. With AVX2 and elsewhere 32 bits are better there.
const SMP_SHORT_TOO: bool = cfg!(all(target_arch = "x86_64", not(target_feature = "avx2")));
// `v / n` for an `n` above 1. LLVM makes no vectors of that in WebAssembly, so there it is the product and the shifts
// of Granlund and Montgomery (1994), which are right for every `v` and `n`.
#[inline(always)] fn __smp_div(v: u16, n: u16) -> u16 {
    if !cfg!(target_family = "wasm") { return v / n; }
    let k = 16 - (n - 1).leading_zeros();
    let m = (((1u64 << (16 + k)) - 1) / n as u64 + 1) as u16;
    let t = (v as u32 * m as u32 >> 16) as u16;
    t.wrapping_add(v.wrapping_sub(t) >> 1) >> (k - 1)
}
#[inline(always)] fn __smp_div_signed(v: i16, n: i16) -> u16 {
    if !cfg!(target_family = "wasm") { return (v / n) as u16; }
    let q = __smp_div(v.unsigned_abs(), n as u16);
    if v < 0 { q.wrapping_neg() } else { q }
}
// `v / (1 << k)` for a `k` from 1 to 14.
#[inline(always)] fn __smp_div_2k(v: i16, k: u32) -> u16 { (v.wrapping_add(((v >> 15) as u16 >> (16 - k)) as i16) >> k) as u16 }
// `v / 255` for a `v` up to 65279. x86 has the high half of a product for vectors of 16-bit numbers; elsewhere
// these steps are faster.
#[inline(always)] fn __smp_div255(v: u16) -> u16 { if cfg!(any(target_arch = "x86", target_arch = "x86_64")) { v / 255 } else { v.wrapping_add(1).wrapping_add(v >> 8) >> 8 } }
// The blocks of `pixel_blocks`: `N` elements from `at` on, if the list has them.
#[inline(always)] fn __smp_block<T, const N: usize>(xs: &[T], at: usize) -> Option<&[T; N]> { xs.get(at..)?.first_chunk() }
#[inline(always)] fn __smp_block_mut<T, const N: usize>(xs: &mut [T], at: usize) -> Option<&mut [T; N]> { xs.get_mut(at..)?.first_chunk_mut() }
// Pixels of `L` bytes that start `step` apart.
#[inline(always)] fn __smp_every<const L: usize, const N: usize>(xs: &[u8], at: usize, step: usize) -> Option<[u8; N]> {
    let xs = xs.get(at..)?.get(..(N / L - 1).checked_mul(step)?.checked_add(L)?)?;
    let mut all = [0; N];
    for (k, to) in all.chunks_exact_mut(L).enumerate() { to.copy_from_slice(&xs[k * step..k * step + L]); }
    Some(all)
}
// Byte `C` of each pixel, for its four bytes. LLVM makes vectors of this if it is done in words, and in three loops.
#[inline(always)] fn __smp_spread<const C: usize>(xs: &[u8; 64]) -> [u8; 64] {
    let mut w = [0u32; 16];
    for i in 0..16 { w[i] = u32::from_le_bytes(xs[4 * i..4 * i + 4].try_into().unwrap()); }
    for i in 0..16 { let x = w[i] >> (8 * C) & 255; let x = x | x << 8; w[i] = x | x << 16; }
    let mut all = [0; 64];
    for i in 0..16 { all[4 * i..4 * i + 4].copy_from_slice(&w[i].to_le_bytes()); }
    all
}
// `xs[at]`, `xs[at + 1]` and so on for each of `L` channels. One that `xs` does not have is not used.
#[inline(always)] fn __smp_table<T: Copy + Default, const L: usize, const N: usize>(xs: &[T], at: usize) -> [T; N] {
    let mut of = [T::default(); L];
    for (k, x) in of.iter_mut().enumerate() { *x = xs.get(at.wrapping_add(k)).copied().unwrap_or_default(); }
    __smp_lanes(of)
}
#[inline(always)] const fn __smp_lanes<T: Copy, const L: usize, const N: usize>(of: [T; L]) -> [T; N] {
    let mut all = [of[0]; N];
    let mut k = 0;
    while k < N { all[k] = of[k % L]; k += 1; }
    all
}
fn min_usize(a: usize, b: usize) -> usize { if a < b { a } else { b } }
fn max_usize(a: usize, b: usize) -> usize { if a > b { a } else { b } }
fn clamp_usize(x: usize, lo: usize, hi: usize) -> usize { if x < lo { lo } else if x > hi { hi } else { x } }
fn min_f64(a: f64, b: f64) -> f64 { if a < b { a } else { b } }
fn max_f64(a: f64, b: f64) -> f64 { if a > b { a } else { b } }
fn min_f32(a: f32, b: f32) -> f32 { if a < b { a } else { b } }
fn max_f32(a: f32, b: f32) -> f32 { if a > b { a } else { b } }
fn abs_f64(x: f64) -> f64 { x.abs() }
fn abs_f32(x: f32) -> f32 { x.abs() }
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 { if x < lo { lo } else if x > hi { hi } else { x } }
fn clamp_f64(x: f64, lo: f64, hi: f64) -> f64 { if x < lo { lo } else if x > hi { hi } else { x } }
// === @smp-bits-begin ===
// A shift by the width of the value or more traps in every build; `>>` alone would mask the amount in
// a release build. A constant amount leaves no test behind. `shr_i32` and `shr_i64` copy the sign bit.
#[cold] #[inline(never)] const fn __smp_bad_shift() -> ! { panic!("shift amount is not below the width of the value") }
#[inline(always)] const fn __smp_shift_by(s: u32, bits: u32) -> u32 { if s >= bits { __smp_bad_shift() } s }
// `x << k` and `x >> k` for an amount that may be too large. The amount can have another type than `x`.
trait SmpShift { const WIDTH: u32; fn amount(&self) -> u32; }
impl<T: SmpShift> SmpShift for &T { const WIDTH: u32 = T::WIDTH; #[inline(always)] fn amount(&self) -> u32 { (**self).amount() } }
macro_rules! __smp_shift_int { ($($t:ty)*) => { $(impl SmpShift for $t {
    const WIDTH: u32 = <$t>::BITS;
    #[inline(always)] fn amount(&self) -> u32 { u32::try_from(*self).unwrap_or(u32::MAX) }
})* } }
__smp_shift_int!(u8 u16 u32 u64 usize i8 i16 i32 i64 isize);
#[inline(always)] fn __smp_shift_ok<T: SmpShift, K: SmpShift>(_: &T, k: &K) { if k.amount() >= T::WIDTH { __smp_bad_shift() } }
#[inline(always)] fn __smp_shl<T: SmpShift + std::ops::Shl<u32, Output = T>, K: SmpShift>(x: T, k: K) -> T { __smp_shift_ok(&x, &k); x << k.amount() }
#[inline(always)] fn __smp_shr<T: SmpShift + std::ops::Shr<u32, Output = T>, K: SmpShift>(x: T, k: K) -> T { __smp_shift_ok(&x, &k); x >> k.amount() }
#[inline(always)] const fn shl_u32(x: u32, s: u32) -> u32 { x.wrapping_shl(__smp_shift_by(s, 32)) }
#[inline(always)] const fn shr_u32(x: u32, s: u32) -> u32 { x.wrapping_shr(__smp_shift_by(s, 32)) }
#[inline(always)] const fn shl_i32(x: i32, s: u32) -> i32 { x.wrapping_shl(__smp_shift_by(s, 32)) }
#[inline(always)] const fn shr_i32(x: i32, s: u32) -> i32 { x.wrapping_shr(__smp_shift_by(s, 32)) }
#[inline(always)] const fn shl_u64(x: u64, s: u32) -> u64 { x.wrapping_shl(__smp_shift_by(s, 64)) }
#[inline(always)] const fn shr_u64(x: u64, s: u32) -> u64 { x.wrapping_shr(__smp_shift_by(s, 64)) }
#[inline(always)] const fn shl_i64(x: i64, s: u32) -> i64 { x.wrapping_shl(__smp_shift_by(s, 64)) }
#[inline(always)] const fn shr_i64(x: i64, s: u32) -> i64 { x.wrapping_shr(__smp_shift_by(s, 64)) }
// === @smp-bits-end ===
// Two guards against faults of LLVM. A loop with a fence in it does not become vectors:
// https://github.com/llvm/llvm-project/issues/244178. In WebAssembly a value between two shifts goes through memory:
// https://github.com/llvm/llvm-project/issues/236748.
#[inline(always)] fn __smp_alone<T>(x: T) -> T { std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::Acquire); x }
#[inline(always)] fn __smp_apart<T>(x: T) -> T { if cfg!(target_family = "wasm") { std::hint::black_box(x) } else { x } }
// Rounding in steps that LLVM makes vectors of. Rust calls a function for each number where the CPU has no instruction:
// x86-64 has them since SSE4.1 only, and WebAssembly has none for `round`.
const SMP_ROUNDS_BY_CALL: bool = cfg!(all(target_arch = "x86_64", not(target_feature = "sse4.1")));
trait SmpRound: Copy { fn __smp_round_ties_even(self) -> Self; fn __smp_floor(self) -> Self; fn __smp_ceil(self) -> Self; fn __smp_trunc(self) -> Self; fn __smp_round(self) -> Self; }
macro_rules! __smp_rounding { ($($t:ident $big:literal $half:literal;)*) => { $(impl SmpRound for $t {
    // Adding 2^23 (f32) or 2^52 (f64) leaves no room for a fraction, so the sum is a whole number, ties to even.
    // Larger numbers are whole already, and NaN fails the comparison.
    #[inline(always)] fn __smp_round_ties_even(self) -> $t {
        if !SMP_ROUNDS_BY_CALL { return self.round_ties_even(); }
        let a = self.abs();
        if a < $big { (a + $big - $big).copysign(self) } else { self }
    }
    #[inline(always)] fn __smp_floor(self) -> $t {
        if !SMP_ROUNDS_BY_CALL { return self.floor(); }
        let t = self.__smp_round_ties_even();
        t - if t > self { 1.0 } else { 0.0 }
    }
    #[inline(always)] fn __smp_ceil(self) -> $t { if SMP_ROUNDS_BY_CALL { -(-self).__smp_floor() } else { self.ceil() } }
    #[inline(always)] fn __smp_trunc(self) -> $t { if SMP_ROUNDS_BY_CALL { self.abs().__smp_floor().copysign(self) } else { self.trunc() } }
    // Half less one bit: with 0.5 the number before 0.5 would become 1.
    #[inline(always)] fn __smp_round(self) -> $t {
        if !SMP_ROUNDS_BY_CALL && !cfg!(target_family = "wasm") { return self.round(); }
        let half: $t = $half;
        (self + half.copysign(self)).__smp_trunc()
    }
})* } }
__smp_rounding! { f32 8388608.0 0.49999997; f64 4503599627370496.0 0.49999999999999994; }
// `x as T` for a float, with the value that `as` has, also in steps that LLVM makes vectors of. ARM needs none of this.
trait SmpTo<T> { fn __smp_to(self) -> T; }
macro_rules! __smp_to_small { ($($f:ident: $($t:ident)*;)*) => { $($(impl SmpTo<$t> for $f { #[inline(always)] fn __smp_to(self) -> $t {
    if cfg!(target_family = "wasm") && std::mem::size_of::<$f>() == 4 { return (self as i32).clamp($t::MIN as i32, $t::MAX as i32) as $t; }
    if !cfg!(any(target_arch = "x86_64", target_family = "wasm")) { return self as $t; }
    let x = if $t::MIN == 0 || self == self { self } else { 0.0 };
    let x = if x > $t::MIN as $f { x } else { $t::MIN as $f };
    let x = if x < $t::MAX as $f { x } else { $t::MAX as $f };
    // LLVM makes no vectors of a conversion from f64 to WebAssembly. This sum has the whole number in its last bits.
    if cfg!(target_family = "wasm") { return ((x as f64).trunc() + 6755399441055744.0).to_bits() as $t; }
    // SAFETY: `x` is a number from `MIN` to `MAX`.
    (unsafe { x.to_int_unchecked::<i32>() }) as $t
} })*)* } }
__smp_to_small! { f32: u8 i8 u16 i16; f64: u8 i8 u16 i16; }
macro_rules! __smp_to_i32 { ($($f:ident)*) => { $(impl SmpTo<i32> for $f { #[inline(always)] fn __smp_to(self) -> i32 {
    if !cfg!(target_arch = "x86_64") { return self as i32; }
    // SAFETY: without its fraction the number is an `i32`. As an `f32` the lower limit is -2147483648 itself.
    if self > -2147483649.0 && self < 2147483648.0 { unsafe { self.to_int_unchecked::<i32>() } } else if self > 0.0 { i32::MAX } else if self < 0.0 { i32::MIN } else { 0 }
} })* } }
__smp_to_i32! { f32 f64 }
fn floor_f32(x: f32) -> f32 { x.__smp_floor() }
fn ceil_f32(x: f32) -> f32 { x.__smp_ceil() }
fn round_f32(x: f32) -> f32 { x.__smp_round() }
fn trunc_f32(x: f32) -> f32 { x.__smp_trunc() }
fn fract_f32(x: f32) -> f32 { x - x.__smp_floor() }
fn floor_f64(x: f64) -> f64 { x.__smp_floor() }
fn ceil_f64(x: f64) -> f64 { x.__smp_ceil() }
fn round_f64(x: f64) -> f64 { x.__smp_round() }
fn trunc_f64(x: f64) -> f64 { x.__smp_trunc() }
fn fract_f64(x: f64) -> f64 { x - x.__smp_floor() }
fn sqrt_f64(x: f64) -> f64 { x.sqrt() }
fn sin_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(x).sin()) } else { x.sin() } }
fn cos_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(x).cos()) } else { x.cos() } }
fn tan_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(x).tan()) } else { x.tan() } }
fn exp_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(x).exp()) } else { smp_canon_f32(x.exp()) } }
fn log_f32(x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(x).ln()) } else { smp_canon_f32(x.ln()) } }
fn sqrt_f32(x: f32) -> f32 { smp_canon_f32(x.sqrt()) }
fn pow_f32(a: f32, b: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(a).pow(F32x4::splat(b))) } else { smp_canon_f32(a.powf(b)) } }
fn atan2_f32(y: f32, x: f32) -> f32 { if __smp_dst_on() { __smp_det_f32(F32x4::splat(y).atan2(F32x4::splat(x))) } else { smp_canon_f32(y.atan2(x)) } }
fn sin_f64(x: f64) -> f64 { if __smp_dst_on() { __smp_det_f64(F64x2::splat(x).sin()) } else { smp_canon_f64(x.sin()) } }
fn cos_f64(x: f64) -> f64 { if __smp_dst_on() { __smp_det_f64(F64x2::splat(x).cos()) } else { smp_canon_f64(x.cos()) } }
fn tan_f64(x: f64) -> f64 { if __smp_dst_on() { __smp_det_f64(F64x2::splat(x).tan()) } else { smp_canon_f64(x.tan()) } }
fn exp_f64(x: f64) -> f64 { if __smp_dst_on() { __smp_det_f64(F64x2::splat(x).exp()) } else { smp_canon_f64(x.exp()) } }
fn log_f64(x: f64) -> f64 { if __smp_dst_on() { __smp_det_f64(F64x2::splat(x).ln()) } else { smp_canon_f64(x.ln()) } }
fn pow_f64(a: f64, b: f64) -> f64 { smp_canon_f64(a.powf(b)) }
fn atan2_f64(y: f64, x: f64) -> f64 { smp_canon_f64(y.atan2(x)) }
fn mix_f32(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }
fn smoothstep_f32(e0: f32, e1: f32, x: f32) -> f32 { let t = clamp_f32((x - e0) / (e1 - e0), 0.0, 1.0); t * t * (3.0 - 2.0 * t) }
fn mix_f64(a: f64, b: f64, t: f64) -> f64 { a + (b - a) * t }
fn smoothstep_f64(e0: f64, e1: f64, x: f64) -> f64 { let t = clamp_f64((x - e0) / (e1 - e0), 0.0, 1.0); t * t * (3.0 - 2.0 * t) }
// A number below 1e-30 in size becomes 0, long before it gets so small that a CPU is slow with it.
trait SmpFlush { fn flush(self) -> Self; }
impl SmpFlush for f32 { #[inline(always)] fn flush(self) -> f32 { if self.abs() < 1e-30 { 0.0 } else { self } } }
impl SmpFlush for f64 { #[inline(always)] fn flush(self) -> f64 { if self.abs() < 1e-30 { 0.0 } else { self } } }

#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec2 { pub x: f32, pub y: f32 }
#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Vec4 { pub x: f32, pub y: f32, pub z: f32, pub w: f32 }
// The operators, lane by lane. A number beside a vector stands for a vector full of it.
macro_rules! __smp_small_vector { ($v:ident $($x:ident)+) => {
    impl $v {
        #[inline(always)] fn __smp_splat(x: f32) -> $v { $v { $($x: x),+ } }
        #[inline(always)] fn __smp_each(self, r: $v, f: impl Fn(f32, f32) -> f32) -> $v { $v { $($x: f(self.$x, r.$x)),+ } }
    }
    impl std::ops::Neg for $v { type Output = $v; #[inline(always)] fn neg(self) -> $v { $v { $($x: -self.$x),+ } } }
    __smp_small_vector!(@ $v Add add AddAssign add_assign +);
    __smp_small_vector!(@ $v Sub sub SubAssign sub_assign -);
    __smp_small_vector!(@ $v Mul mul MulAssign mul_assign *);
    __smp_small_vector!(@ $v Div div DivAssign div_assign /);
}; (@ $v:ident $Op:ident $op:ident $Set:ident $set:ident $sign:tt) => {
    impl std::ops::$Op for $v { type Output = $v; #[inline(always)] fn $op(self, r: $v) -> $v { self.__smp_each(r, |a, b| a $sign b) } }
    impl std::ops::$Op<f32> for $v { type Output = $v; #[inline(always)] fn $op(self, r: f32) -> $v { self $sign $v::__smp_splat(r) } }
    impl std::ops::$Op<$v> for f32 { type Output = $v; #[inline(always)] fn $op(self, r: $v) -> $v { $v::__smp_splat(self) $sign r } }
    impl<T> std::ops::$Set<T> for $v where $v: std::ops::$Op<T, Output = $v> { #[inline(always)] fn $set(&mut self, r: T) { *self = *self $sign r; } }
} }
__smp_small_vector!(Vec2 x y);
__smp_small_vector!(Vec3 x y z);
__smp_small_vector!(Vec4 x y z w);
const fn vec2(x: f32, y: f32) -> Vec2 { Vec2 { x, y } }
const fn vec3(x: f32, y: f32, z: f32) -> Vec3 { Vec3 { x, y, z } }
const fn vec4(x: f32, y: f32, z: f32, w: f32) -> Vec4 { Vec4 { x, y, z, w } }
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

#[derive(Clone, Debug, PartialEq)] pub struct Signal<T> { val: T, ver: u64 }
impl<T: PartialEq + Clone> Signal<T> {
    pub fn new(val: T) -> Self { Self { val, ver: 0 } }
    pub fn get(&self) -> T { self.val.clone() }
    pub fn set(&mut self, next: T) -> bool { if self.val != next { self.val = next; self.ver += 1; true } else { false } }
    pub fn version(&self) -> u64 { self.ver }
}
fn signal<T: PartialEq + Clone>(v: T) -> Signal<T> { Signal::new(v) }

// Deterministic ordered DetMap (BTreeMap) + DST-seeded O(1) FastDetMap (FxHash)
pub enum __SmpRef<'a, T> { Borrowed(&'a T), Owned(T) }
impl<'a, T> std::ops::Deref for __SmpRef<'a, T> {
    type Target = T;
    fn deref(&self) -> &T { match self { Self::Borrowed(v) => v, Self::Owned(v) => v } }
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DetMap<K: Ord, V> { inner: std::collections::BTreeMap<K, V> }
impl<K: Ord, V> DetMap<K, V> {
    pub fn __smp_at(&self, k: &K) -> &V { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map")) }
    pub fn __smp_at_mut(&mut self, k: &K) -> &mut V { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map")) }
    pub fn __smp_at_show(&self, k: &K) -> &V where K: std::fmt::Debug { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_at_mut_show(&mut self, k: &K) -> &mut V where K: std::fmt::Debug { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_get_ref(&self, k: &K) -> Option<&V> { self.inner.get(k) }
    pub fn __smp_insert_mut(&mut self, k: K, v: V) -> &mut V { self.inner.entry(k).or_insert(v) }
    pub fn __smp_set_ref(&mut self, k: &K, v: V) where K: Clone { if let Some(s) = self.inner.get_mut(k) { *s = v; } else { self.inner.insert(k.clone(), v); } }
    pub fn __smp_contains_key(&self, k: &K) -> bool { self.inner.contains_key(k) }
}
impl<V> DetMap<String, V> {
    pub fn __smp_at_str(&self, k: &str) -> &V { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_at_mut_str(&mut self, k: &str) -> &mut V { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_get_ref_str(&self, k: &str) -> Option<&V> { self.inner.get(k) }
    pub fn __smp_contains_str(&self, k: &str) -> bool { self.inner.contains_key(k) }
    pub fn __smp_set_str(&mut self, k: &str, v: V) { if let Some(s) = self.inner.get_mut(k) { *s = v; } else { self.inner.insert(k.to_string(), v); } }
}
impl<K: Ord + Clone, V: Clone> DetMap<K, V> {
    pub fn new() -> Self { Self { inner: std::collections::BTreeMap::new() } }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> { self.inner.insert(k, v) }
    pub fn get(&self, k: K) -> Option<V> { self.inner.get(&k).cloned() }
    pub fn get_or(&self, k: K, default: V) -> V { self.inner.get(&k).cloned().unwrap_or(default) }
    pub fn remove(&mut self, k: K) -> Option<V> { self.inner.remove(&k) }
    // The same for a key that does not copy by itself.
    pub fn __smp_get(&self, k: &K) -> Option<V> { self.inner.get(k).cloned() }
    pub fn __smp_get_or(&self, k: &K, default: V) -> V { self.inner.get(k).cloned().unwrap_or(default) }
    pub fn __smp_remove(&mut self, k: &K) -> Option<V> { self.inner.remove(k) }
    pub fn contains_key(&self, k: K) -> bool { self.inner.contains_key(&k) }
    pub fn len(&self) -> usize { self.inner.len() }
    pub fn is_empty(&self) -> bool { self.inner.is_empty() }
    pub fn keys(&self) -> Vec<K> { self.inner.keys().cloned().collect() }
    pub fn __smp_each(&self) -> std::collections::btree_map::Iter<'_, K, V> { self.inner.iter() }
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
#[derive(Clone, Debug, PartialEq)]
pub struct FastDetMap<K: Eq + std::hash::Hash, V> { inner: std::collections::HashMap<K, V, SmpFxBuildHasher> }
impl<K: Eq + std::hash::Hash, V> FastDetMap<K, V> {
    pub fn __smp_at(&self, k: &K) -> &V { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map")) }
    pub fn __smp_at_mut(&mut self, k: &K) -> &mut V { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map")) }
    pub fn __smp_at_show(&self, k: &K) -> &V where K: std::fmt::Debug { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_at_mut_show(&mut self, k: &K) -> &mut V where K: std::fmt::Debug { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_get_ref(&self, k: &K) -> Option<&V> { self.inner.get(k) }
    pub fn __smp_insert_mut(&mut self, k: K, v: V) -> &mut V { self.inner.entry(k).or_insert(v) }
    pub fn __smp_set_ref(&mut self, k: &K, v: V) where K: Clone { if let Some(s) = self.inner.get_mut(k) { *s = v; } else { self.inner.insert(k.clone(), v); } }
    pub fn __smp_contains_key(&self, k: &K) -> bool { self.inner.contains_key(k) }
}
impl<V> FastDetMap<String, V> {
    pub fn __smp_at_str(&self, k: &str) -> &V { self.inner.get(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_at_mut_str(&mut self, k: &str) -> &mut V { self.inner.get_mut(k).unwrap_or_else(|| panic!("key not found in map: {:?}", k)) }
    pub fn __smp_get_ref_str(&self, k: &str) -> Option<&V> { self.inner.get(k) }
    pub fn __smp_contains_str(&self, k: &str) -> bool { self.inner.contains_key(k) }
    pub fn __smp_set_str(&mut self, k: &str, v: V) { if let Some(s) = self.inner.get_mut(k) { *s = v; } else { self.inner.insert(k.to_string(), v); } }
}
impl<K: Eq + std::hash::Hash + Clone, V: Clone> FastDetMap<K, V> {
    pub fn new() -> Self {
        let seed = if __smp_dst_on() { Rng.next_u64() } else { 0x9E3779B97F4A7C15 };
        Self { inner: std::collections::HashMap::with_hasher(SmpFxBuildHasher { seed }) }
    }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> { self.inner.insert(k, v) }
    pub fn get(&self, k: K) -> Option<V> { self.inner.get(&k).cloned() }
    pub fn get_or(&self, k: K, def: V) -> V { self.inner.get(&k).cloned().unwrap_or(def) }
    pub fn __smp_get(&self, k: &K) -> Option<V> { self.inner.get(k).cloned() }
    pub fn __smp_get_or(&self, k: &K, def: V) -> V { self.inner.get(k).cloned().unwrap_or(def) }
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

#[derive(Clone, Debug, PartialEq)] struct ArenaSlot<T> { generation: std::num::NonZeroU32, value: Option<T> }
#[derive(Clone, Debug, PartialEq)] pub struct Arena<T> { slots: Vec<ArenaSlot<T>>, free: Vec<u32>, live: usize, epoch: u32 }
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

#[derive(Clone, Copy, Debug, PartialEq)]
struct DenseSlot { dense_idx: u32, generation: std::num::NonZeroU32 }
#[derive(Clone, Debug, PartialEq)]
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

// `a + b` of two texts
fn __smp_join(a: &str, b: &str) -> String { [a, b].concat() }

// `s[a..b]` of a text. No end is cut off or counted from the back, as it is for a list: a part of a number would look
// like a whole one.
#[inline]
fn __smp_text(s: &str, a: Option<i128>, b: Option<i128>, inclusive: bool) -> &str {
    let (a, b) = (a.unwrap_or(0), b.map_or(s.len() as i128, |b| b + inclusive as i128));
    if 0 <= a && a <= b && b <= s.len() as i128 {
        if let Some(part) = s.get(a as usize..b as usize) { return part; }
    }
    __smp_no_text(s, a, b)
}
#[cold] #[inline(never)]
fn __smp_no_text(s: &str, a: i128, b: i128) -> ! {
    if a > b { panic!("cannot take the part {}..{} of a text: it ends before it begins", a, b) }
    if a < 0 || b > s.len() as i128 { panic!("cannot take the part {}..{} of a text: it has {} bytes", a, b, s.len()) }
    panic!("cannot take the part {}..{} of a text: byte {} is inside of a character", a, b, if s.is_char_boundary(a as usize) { b } else { a })
}

// Zero-copy multidimensional StridedView + Broadcasting
fn __smp_norm_idx(x: isize, len: isize) -> isize { if x < 0 { len + x } else { x } }
#[inline(always)]
fn __smp_slice_end<T: Copy + Default + PartialOrd + TryInto<isize>>(x: T) -> isize {
    x.try_into().unwrap_or(if x < T::default() { isize::MIN } else { isize::MAX }).clamp(isize::MIN / 2, isize::MAX / 2)
}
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

/// `get_unchecked` of Rust also tells LLVM that the index is below the length. A loop that says so of
/// `xs[at + 1]` needs `at + 1` in all lanes when it is made of vectors, and took up to twice as long.
pub trait SmpUnchecked {
    type Item;
    unsafe fn __smp_get_unchecked(&self, i: usize) -> &Self::Item;
    unsafe fn __smp_get_unchecked_mut(&mut self, i: usize) -> &mut Self::Item;
}
impl<T> SmpUnchecked for [T] {
    type Item = T;
    #[inline(always)]
    unsafe fn __smp_get_unchecked(&self, i: usize) -> &T {
        debug_assert!(i < self.len());
        unsafe { &*self.as_ptr().add(i) }
    }
    #[inline(always)]
    unsafe fn __smp_get_unchecked_mut(&mut self, i: usize) -> &mut T {
        debug_assert!(i < self.len());
        unsafe { &mut *self.as_mut_ptr().add(i) }
    }
}

/// `xs[a..b]` without a step: the elements are next to each other, so it is a slice itself.
pub trait SmpPart {
    type Item;
    fn __smp_part(&self, s: Option<isize>, e: Option<isize>, inc: bool) -> &[Self::Item];
    fn __smp_part_mut(&mut self, s: Option<isize>, e: Option<isize>, inc: bool) -> &mut [Self::Item];
}
impl<T> SmpPart for [T] {
    type Item = T;
    fn __smp_part(&self, s: Option<isize>, e: Option<isize>, inc: bool) -> &[T] {
        let (at, n, _) = __smp_slice_axis(0, self.len(), 1, s, e, 1, inc);
        &self[at..at + n]
    }
    fn __smp_part_mut(&mut self, s: Option<isize>, e: Option<isize>, inc: bool) -> &mut [T] {
        let (at, n, _) = __smp_slice_axis(0, self.len(), 1, s, e, 1, inc);
        &mut self[at..at + n]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StridedView1<'a, T> { pub data: &'a [T], pub offset: usize, pub len: usize, pub stride: isize }
impl<'a, T: Copy> StridedView1<'a, T> {
    fn __smp_part(&self, s: Option<isize>, e: Option<isize>, inc: bool) -> Self { self.slice(s, e, 1, inc) }
    fn __smp_as_v1(&self) -> Self { *self }
    /// `copy(xs[a..b:2])`: an owned `Vec`, not a second view.
    pub fn to_owned(&self) -> Vec<T> { self.to_vec() }
    pub fn at(&self, i: usize) -> T { self[i] }
    pub fn slice(&self, s: Option<isize>, e: Option<isize>, st: isize, inc: bool) -> Self {
        let (offset, len, stride) = __smp_slice_axis(self.offset, self.len, self.stride, s, e, st, inc);
        Self { data: self.data, offset, len, stride }
    }
    pub fn is_c_contiguous(&self) -> bool { self.len <= 1 || self.stride == 1 }
    pub fn to_vec(&self) -> Vec<T> { (0..self.len).map(|i| self.at(i)).collect() }
}

impl<T> std::ops::Index<usize> for StridedView1<'_, T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        assert!(i < self.len, "StridedView1 index out of bounds");
        &self.data[((self.offset as isize) + (i as isize) * self.stride) as usize]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StridedView2<'a, T> { pub data: &'a [T], pub offset: usize, pub rows: usize, pub cols: usize, pub row_stride: isize, pub col_stride: isize }
impl<'a, T: Copy> StridedView2<'a, T> {
    pub fn to_owned(&self) -> Vec<T> { self.to_vec() }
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

// JSON as RFC 8259 has it. What `to_json()` writes, `from_json(text)` reads back as the same value.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonVal { Null, Bool(bool), Int(i64), UInt(u64), Float(f64), Str(String), List(Vec<JsonVal>), Object(Vec<JsonField>) }
#[derive(Clone, Debug, PartialEq)]
pub struct JsonField { pub name: String, pub value: JsonVal }
impl JsonVal {
    pub fn get(&self, name: &str) -> Option<JsonVal> {
        match self { JsonVal::Object(fs) => fs.iter().find(|f| f.name == name).map(|f| f.value.clone()), _ => None }
    }
    pub fn at(&self, i: usize) -> Option<JsonVal> {
        match self { JsonVal::List(xs) => xs.get(i).cloned(), _ => None }
    }
    pub fn len(&self) -> usize {
        match self { JsonVal::List(xs) => xs.len(), JsonVal::Object(fs) => fs.len(), _ => 0 }
    }
    pub fn set(&mut self, name: &str, value: JsonVal) -> bool {
        let JsonVal::Object(fs) = self else { return false };
        match fs.iter_mut().find(|f| f.name == name) {
            Some(f) => f.value = value,
            None => fs.push(JsonField { name: name.to_string(), value }),
        }
        true
    }
    pub fn is_null(&self) -> bool { matches!(self, JsonVal::Null) }
    pub fn as_bool(&self) -> Option<bool> {
        match self { JsonVal::Bool(b) => Some(*b), _ => None }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self { JsonVal::Int(n) => Some(*n), JsonVal::UInt(n) => i64::try_from(*n).ok(), _ => None }
    }
    pub fn as_u64(&self) -> Option<u64> {
        match self { JsonVal::Int(n) => u64::try_from(*n).ok(), JsonVal::UInt(n) => Some(*n), _ => None }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self { JsonVal::Int(n) => Some(*n as f64), JsonVal::UInt(n) => Some(*n as f64), JsonVal::Float(x) => Some(*x), _ => None }
    }
    pub fn as_str(&self) -> Option<String> {
        match self { JsonVal::Str(s) => Some(s.clone()), _ => None }
    }
    pub fn as_list(&self) -> Option<Vec<JsonVal>> {
        match self { JsonVal::List(xs) => Some(xs.clone()), _ => None }
    }
    pub fn as_object(&self) -> Option<Vec<JsonField>> {
        match self { JsonVal::Object(fs) => Some(fs.clone()), _ => None }
    }
}
// What `get_extra` gives for a field that is no text.
impl JsonVal { pub fn __smp_as_text(self) -> String { if let JsonVal::Str(s) = self { s } else { self.to_json() } } }

fn __smp_json_text(s: &str, out: &mut String) {
    out.push('"');
    let mut from = 0;
    for (i, b) in s.bytes().enumerate() {
        let short = match b { b'"' => "\\\"", b'\\' => "\\\\", 8 => "\\b", 9 => "\\t", 10 => "\\n", 12 => "\\f", 13 => "\\r", 0..=31 => "", _ => continue };
        out.push_str(&s[from..i]);
        if short.is_empty() { out.push_str(&format!("\\u{:04x}", b)) } else { out.push_str(short) }
        from = i + 1;
    }
    out.push_str(&s[from..]);
    out.push('"');
}
fn __smp_json_esc(s: &str) -> String { let mut out = String::with_capacity(s.len() + 2); __smp_json_text(s, &mut out); out }
fn __smp_json_field<T: SmpWriteJson>(out: &mut String, name: &str, value: &T) {
    // No value ends in this bracket, so an object that ends in it has no field yet.
    if !out.ends_with('{') { out.push(','); }
    __smp_json_text(name, out);
    out.push(':');
    value.__smp_write_json(out);
}
pub trait SmpWriteJson {
    fn __smp_write_json(&self, out: &mut String);
    fn to_json(&self) -> String { let mut out = String::new(); self.__smp_write_json(&mut out); out }
}
macro_rules! __smp_write_plain { ($($t:ident)*) => { $(impl SmpWriteJson for $t {
    fn __smp_write_json(&self, out: &mut String) { let _ = std::fmt::Write::write_fmt(out, format_args!("{}", self)); }
})* } }
__smp_write_plain! { i8 i16 i32 i64 isize u8 u16 u32 u64 usize bool }
macro_rules! __smp_write_float { ($($t:ident)*) => { $(impl SmpWriteJson for $t { fn __smp_write_json(&self, out: &mut String) {
    if !self.is_finite() { panic!("a float that is {} has no JSON: test it with `is_finite()` before `to_json()`", self); }
    // The shortest text that is read back as the same bits. It always has a `.` or an `e`.
    let _ = std::fmt::Write::write_fmt(out, format_args!("{:?}", self));
} })* } }
__smp_write_float! { f32 f64 }
impl SmpWriteJson for str { fn __smp_write_json(&self, out: &mut String) { __smp_json_text(self, out); } }
impl<T: SmpWriteJson + ?Sized> SmpWriteJson for &T { fn __smp_write_json(&self, out: &mut String) { (**self).__smp_write_json(out); } }
impl SmpWriteJson for String { fn __smp_write_json(&self, out: &mut String) { __smp_json_text(self, out); } }
fn __smp_starts_with<A: PartialEq<B>, B>(a: &[A], b: &[B]) -> bool { a.len() >= b.len() && a[..b.len()] == b[..] }
fn __smp_ends_with<A: PartialEq<B>, B>(a: &[A], b: &[B]) -> bool { a.len() >= b.len() && a[a.len() - b.len()..] == b[..] }
impl<T: SmpWriteJson> SmpWriteJson for [T] { fn __smp_write_json(&self, out: &mut String) {
    out.push('[');
    for (i, x) in self.iter().enumerate() { if i > 0 { out.push(','); } x.__smp_write_json(out); }
    out.push(']');
} }
impl<T: SmpWriteJson> SmpWriteJson for Vec<T> { fn __smp_write_json(&self, out: &mut String) { self[..].__smp_write_json(out); } }
impl<T: SmpWriteJson, const N: usize> SmpWriteJson for [T; N] { fn __smp_write_json(&self, out: &mut String) { self[..].__smp_write_json(out); } }
impl<T: SmpWriteJson> SmpWriteJson for Option<T> { fn __smp_write_json(&self, out: &mut String) {
    match self { Some(x) => x.__smp_write_json(out), None => out.push_str("null") }
} }
impl<T: SmpWriteJson> SmpWriteJson for DetMap<String, T> { fn __smp_write_json(&self, out: &mut String) {
    out.push('{');
    for (k, v) in &self.inner { __smp_json_field(out, k, v); }
    out.push('}');
} }
impl SmpWriteJson for JsonVal { fn __smp_write_json(&self, out: &mut String) {
    match self {
        JsonVal::Null => out.push_str("null"),
        JsonVal::Bool(b) => b.__smp_write_json(out),
        JsonVal::Int(n) => n.__smp_write_json(out),
        JsonVal::UInt(n) => n.__smp_write_json(out),
        JsonVal::Float(x) => x.__smp_write_json(out),
        JsonVal::Str(s) => s.__smp_write_json(out),
        JsonVal::List(xs) => xs.__smp_write_json(out),
        JsonVal::Object(fs) => {
            out.push('{');
            for f in fs { __smp_json_field(out, &f.name, &f.value); }
            out.push('}');
        }
    }
} }

pub trait SmpReadJson: Sized {
    fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr>;
    fn from_json(text: &str) -> Result<Self, String> {
        let mut r = SmpJsonText { text, at: 0, depth: 0, names: Vec::new() };
        let v = Self::__smp_read_json(&mut r);
        let v = v.and_then(|v| if r.__smp_next().is_none() { Ok(v) } else { Err(r.__smp_expected("the end of the text")) });
        v.map_err(|e| match e.path.chars().next() {
            None => e.what,
            Some('[') => format!("element `{}`: {}", e.path, e.what),
            Some(_) => format!("field `{}`: {}", e.path, e.what),
        })
    }
}
// `path` leads to the value that is wrong: `user.tags[2]`.
pub struct SmpJsonErr { path: String, what: String }
impl SmpJsonErr {
    fn __smp_in(self, part: &str) -> Self {
        let dot = if self.path.is_empty() || self.path.starts_with('[') { "" } else { "." };
        SmpJsonErr { path: format!("{}{}{}", part, dot, self.path), what: self.what }
    }
}
// Reads the values of a text one after another. `names` has those of the objects around the place, with where they stand.
pub struct SmpJsonText<'a> { text: &'a str, at: usize, depth: usize, names: Vec<(std::borrow::Cow<'a, str>, usize)> }
impl<'a> SmpJsonText<'a> {
    // The byte after the space, if there is one.
    fn __smp_next(&mut self) -> Option<u8> {
        let b = self.text.as_bytes();
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = b.get(self.at) { self.at += 1; }
        b.get(self.at).copied()
    }
    fn __smp_place(&mut self) -> usize { self.__smp_next(); self.at }
    #[cold]
    fn __smp_wrong(&self, what: &str, at: usize) -> SmpJsonErr {
        let before = &self.text[..at];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        SmpJsonErr { path: String::new(), what: format!("{} at line {}, column {}", what, line, column) }
    }
    #[cold]
    fn __smp_expected(&mut self, what: &str) -> SmpJsonErr {
        let at = self.__smp_place();
        let rest = &self.text[at..];
        let found = match (rest.chars().next(), ["true", "false", "null"].iter().find(|w| rest.starts_with(**w))) {
            (None, _) => "the end of the text".to_string(),
            (_, Some(word)) => format!("`{}`", word),
            (Some('{'), _) => "an object".to_string(),
            (Some('['), _) => "a list".to_string(),
            (Some('"'), _) => "a text".to_string(),
            (Some('-' | '0'..='9'), _) => "a number".to_string(),
            (Some(c), _) => format!("`{}`", c.escape_debug()),
        };
        self.__smp_wrong(&format!("expected {} but found {}", what, found), at)
    }
    fn __smp_take(&mut self, b: u8) -> bool {
        let is = self.__smp_next() == Some(b);
        self.at += is as usize;
        is
    }
    fn __smp_word(&mut self, word: &str) -> bool {
        let at = self.__smp_place();
        let is = self.text.as_bytes()[at..].starts_with(word.as_bytes());
        if is { self.at += word.len(); }
        is
    }
    fn __smp_open(&mut self, bracket: u8, what: &str) -> Result<(), SmpJsonErr> {
        if !self.__smp_take(bracket) { return Err(self.__smp_expected(what)); }
        self.depth += 1;
        // Every level takes some of the stack.
        if self.depth > 128 { return Err(self.__smp_wrong("more than 128 lists and objects in one another", self.at - 1)); }
        Ok(())
    }
    // Whether the list or object ends here. If it goes on, the reader stands after the `,`.
    fn __smp_ends(&mut self, bracket: u8, is_first: bool) -> Result<bool, SmpJsonErr> {
        if self.__smp_take(bracket) { self.depth -= 1; return Ok(true); }
        if !is_first && !self.__smp_take(b',') { return Err(self.__smp_expected(if bracket == b']' { "`,` or `]`" } else { "`,` or `}`" })); }
        Ok(false)
    }
    // `each` reads one value.
    fn __smp_list(&mut self, mut each: impl FnMut(&mut Self) -> Result<(), SmpJsonErr>) -> Result<(), SmpJsonErr> {
        self.__smp_open(b'[', "a list")?;
        let mut i = 0usize;
        while !self.__smp_ends(b']', i == 0)? {
            each(self).map_err(|e| e.__smp_in(&format!("[{}]", i)))?;
            i += 1;
        }
        Ok(())
    }
    fn __smp_object(&mut self, mut each: impl FnMut(&mut Self, &str) -> Result<(), SmpJsonErr>) -> Result<(), SmpJsonErr> {
        self.__smp_open(b'{', "an object")?;
        let first = self.names.len();
        while !self.__smp_ends(b'}', self.names.len() == first)? {
            let at = self.__smp_place();
            let name = self.__smp_text("a name in `\"`")?;
            self.names.push((name.clone(), at));
            if !self.__smp_take(b':') { return Err(self.__smp_expected("`:`")); }
            each(self, &name).map_err(|e| e.__smp_in(&name.escape_debug().to_string()))?;
        }
        self.names[first..].sort_unstable();
        if let Some(twice) = self.names[first..].windows(2).find(|w| w[0].0 == w[1].0) {
            return Err(self.__smp_wrong(&format!("second `{}` in one object", twice[1].0.escape_debug()), twice[1].1));
        }
        self.names.truncate(first);
        Ok(())
    }
    fn __smp_need<T>(&self, field: Option<T>, name: &str, object: usize) -> Result<T, SmpJsonErr> {
        field.ok_or_else(|| self.__smp_wrong("missing in the object", object).__smp_in(name))
    }
    fn __smp_enum_object<T>(&mut self, of: &str, mut one: impl FnMut(&mut Self, &str, usize) -> Result<T, SmpJsonErr>) -> Result<T, SmpJsonErr> {
        let open = self.__smp_place();
        self.__smp_open(b'{', "an object")?;
        if self.__smp_take(b'}') {
            self.depth -= 1;
            return Err(self.__smp_wrong(&format!("expected a variant of `{}` in the object", of), open));
        }
        let at = self.__smp_place();
        let name = self.__smp_text("a name in `\"`")?;
        if !self.__smp_take(b':') { return Err(self.__smp_expected("`:`")); }
        let value = one(self, &name, at)?;
        if self.__smp_take(b'}') {
            self.depth -= 1;
            return Ok(value);
        }
        if self.__smp_next() == Some(b',') {
            return Err(self.__smp_wrong(&format!("an object for `{}` must have only one field", of), self.at));
        }
        Err(self.__smp_expected("`}`"))
    }
    fn __smp_text(&mut self, what: &str) -> Result<std::borrow::Cow<'a, str>, SmpJsonErr> {
        if self.__smp_next() != Some(b'"') { return Err(self.__smp_expected(what)); }
        let (text, start) = (self.text, self.at + 1);
        let (mut out, mut from, mut i) = (String::new(), start, start);
        loop {
            match text.as_bytes().get(i) {
                None => return Err(self.__smp_wrong("text without an end", self.at)),
                Some(b'"') => break,
                Some(b @ 0..=31) => return Err(self.__smp_wrong(&format!("control character in a text, where it is written `\\u{:04x}`,", b), i)),
                Some(b'\\') => {
                    out.push_str(&text[from..i]);
                    let (c, len) = self.__smp_escape(i)?;
                    out.push(c);
                    i += len;
                    from = i;
                }
                Some(_) => i += 1,
            }
        }
        self.at = i + 1;
        if from == start { return Ok(std::borrow::Cow::Borrowed(&text[start..i])); }
        out.push_str(&text[from..i]);
        Ok(std::borrow::Cow::Owned(out))
    }
    // The character of the escape at `at`, and its length.
    fn __smp_escape(&self, at: usize) -> Result<(char, usize), SmpJsonErr> {
        let b = self.text.as_bytes();
        let unit = |at: usize| match b.get(at..at + 6)? {
            [b'\\', b'u', hex @ ..] => hex.iter().try_fold(0, |n, d| Some(n * 16 + (*d as char).to_digit(16)?)),
            _ => None,
        };
        let what = match b.get(at + 1) {
            Some(c @ (b'"' | b'\\' | b'/')) => return Ok((*c as char, 2)),
            Some(b'b') => return Ok(('\u{8}', 2)),
            Some(b'f') => return Ok(('\u{c}', 2)),
            Some(b'n') => return Ok(('\n', 2)),
            Some(b'r') => return Ok(('\r', 2)),
            Some(b't') => return Ok(('\t', 2)),
            Some(b'u') => match (unit(at), unit(at + 6)) {
                (None, _) => "`\\u` without four hex digits",
                (Some(high @ 0xd800..=0xdbff), Some(low @ 0xdc00..=0xdfff)) => {
                    let c = char::from_u32(0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00));
                    return Ok((c.expect("two halves make a character"), 12));
                }
                (Some(c), _) => match char::from_u32(c) {
                    Some(c) => return Ok((c, 6)),
                    None => "half a character without its other half",
                },
            },
            _ => "unknown escape in a text",
        };
        Err(self.__smp_wrong(what, at))
    }
    // The text of a number, and whether it is written as a whole one.
    fn __smp_number(&mut self, what: &str) -> Result<(&'a str, bool), SmpJsonErr> {
        if !matches!(self.__smp_next(), Some(b'-' | b'0'..=b'9')) { return Err(self.__smp_expected(what)); }
        let (text, start) = (self.text, self.at);
        let b = text.as_bytes();
        let digits = |mut i: usize| { while b.get(i).is_some_and(|d| d.is_ascii_digit()) { i += 1; } i };
        let first = start + (b[start] == b'-') as usize;
        let whole = digits(first);
        let mut end = whole;
        let mut good = whole == first + 1 || whole > first && b[first] != b'0';
        if b.get(end) == Some(&b'.') {
            let from = end + 1;
            end = digits(from);
            good &= end > from;
        }
        if let Some(b'e' | b'E') = b.get(end) {
            let from = end + 1 + matches!(b.get(end + 1), Some(b'+' | b'-')) as usize;
            end = digits(from);
            good &= end > from;
        }
        if !good { return Err(self.__smp_wrong(&format!("wrong number {}", __smp_json_short(&text[start..end])), start)); }
        self.at = end;
        Ok((&text[start..end], end == whole))
    }
    fn __smp_whole<T: TryFrom<i128>>(&mut self, of: &str) -> Result<T, SmpJsonErr> {
        let (n, is_whole) = self.__smp_number(&format!("a whole number (`{}`)", of))?;
        let at = self.at - n.len();
        if !is_whole { return Err(self.__smp_wrong(&format!("expected a whole number (`{}`) but found {}", of, __smp_json_short(n)), at)); }
        let fits = n.parse::<i128>().ok().and_then(|n| T::try_from(n).ok());
        fits.ok_or_else(|| self.__smp_wrong(&format!("{} does not fit in `{}`", __smp_json_short(n), of), at))
    }
    // Reads over a value.
    fn __smp_skip(&mut self) -> Result<(), SmpJsonErr> {
        match self.__smp_next() {
            Some(b'{') => self.__smp_object(|r, _| r.__smp_skip()),
            Some(b'[') => self.__smp_list(|r| r.__smp_skip()),
            Some(b'"') => self.__smp_text("").map(|_| ()),
            Some(b'-' | b'0'..=b'9') => self.__smp_number("").map(|_| ()),
            _ if self.__smp_word("null") || self.__smp_word("true") || self.__smp_word("false") => Ok(()),
            _ => Err(self.__smp_expected("a value")),
        }
    }
}
fn __smp_json_short(n: &str) -> String { if n.len() > 40 { format!("`{}..`", &n[..40]) } else { format!("`{}`", n) } }
macro_rules! __smp_read_whole { ($($t:ident)*) => { $(impl SmpReadJson for $t {
    fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> { r.__smp_whole(stringify!($t)) }
})* } }
__smp_read_whole! { i8 i16 i32 i64 isize u8 u16 u32 u64 usize }
macro_rules! __smp_read_float { ($($t:ident)*) => { $(impl SmpReadJson for $t { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    let (n, _) = r.__smp_number(concat!("a number (`", stringify!($t), "`)"))?;
    match n.parse::<$t>() {
        Ok(x) if x.is_finite() => Ok(x),
        _ => Err(r.__smp_wrong(&format!("{} does not fit in `{}`", __smp_json_short(n), stringify!($t)), r.at - n.len())),
    }
} })* } }
__smp_read_float! { f32 f64 }
impl SmpReadJson for bool { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    if r.__smp_word("true") { Ok(true) } else if r.__smp_word("false") { Ok(false) } else { Err(r.__smp_expected("`true` or `false`")) }
} }
impl SmpReadJson for String { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> { Ok(r.__smp_text("a text")?.into_owned()) } }
impl<T: SmpReadJson> SmpReadJson for Option<T> { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    if r.__smp_word("null") { Ok(None) } else { T::__smp_read_json(r).map(Some) }
} }
impl<T: SmpReadJson> SmpReadJson for Vec<T> { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    let mut out = Vec::new();
    r.__smp_list(|r| { out.push(T::__smp_read_json(r)?); Ok(()) })?;
    Ok(out)
} }
impl<T: SmpReadJson, const N: usize> SmpReadJson for [T; N] { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    let at = r.__smp_place();
    let list = Vec::<T>::__smp_read_json(r)?;
    list.try_into().map_err(|l: Vec<T>| r.__smp_wrong(&format!("expected a list with {} elements but found one with {}", N, l.len()), at))
} }
impl<T: SmpReadJson> SmpReadJson for DetMap<String, T> { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    let mut inner = std::collections::BTreeMap::new();
    r.__smp_object(|r, name| { inner.insert(name.to_string(), T::__smp_read_json(r)?); Ok(()) })?;
    Ok(DetMap { inner })
} }
impl SmpReadJson for JsonVal { fn __smp_read_json(r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {
    Ok(match r.__smp_next() {
        Some(b'{') => {
            let mut fs = Vec::new();
            r.__smp_object(|r, name| { fs.push(JsonField { name: name.to_string(), value: JsonVal::__smp_read_json(r)? }); Ok(()) })?;
            JsonVal::Object(fs)
        }
        Some(b'[') => JsonVal::List(Vec::__smp_read_json(r)?),
        Some(b'"') => JsonVal::Str(String::__smp_read_json(r)?),
        Some(b'-' | b'0'..=b'9') => {
            let (n, is_whole) = r.__smp_number("")?;
            // No integer is `-0`.
            match (n.parse::<i64>(), n.parse::<u64>()) {
                (Ok(i), _) if is_whole && n != "-0" => JsonVal::Int(i),
                (_, Ok(u)) if is_whole => JsonVal::UInt(u),
                _ => { r.at -= n.len(); JsonVal::Float(f64::__smp_read_json(r)?) }
            }
        }
        _ if r.__smp_word("null") => JsonVal::Null,
        _ if r.__smp_word("true") => JsonVal::Bool(true),
        _ if r.__smp_word("false") => JsonVal::Bool(false),
        _ => return Err(r.__smp_expected("a value")),
    })
} }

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
impl SmpInspect for str { fn smp_inspect(&self) -> String { self.to_string() } }
impl<T: SmpInspect + ?Sized> SmpInspect for &T { fn smp_inspect(&self) -> String { (**self).smp_inspect() } }
impl<T: SmpInspect + ?Sized> SmpInspect for &mut T { fn smp_inspect(&self) -> String { (**self).smp_inspect() } }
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
impl<T: SmpInspect> SmpInspect for [T] {
    fn smp_inspect(&self) -> String {
        let parts: Vec<String> = self.iter().map(|x| x.smp_inspect()).collect();
        format!("[{}]", parts.join(", "))
    }
}
// The vectors have the trait as well. Only a program that calls `inspect` may have lists of arrays for it.
macro_rules! __smp_inspect_arrays { ($user:ident) => { impl<T: SmpInspect, const N: usize> SmpInspect for [T; N] { fn smp_inspect(&self) -> String { self[..].smp_inspect() } } } }
__smp_inspect_arrays!(__smp_inspect_check);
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
impl<K: Eq + std::hash::Hash + SmpInspect, V: SmpInspect> SmpInspect for FastDetMap<K, V> {
    fn smp_inspect(&self) -> String {
        let mut parts: Vec<String> = self.inner.iter().map(|(k, v)| format!("{}: {}", k.smp_inspect(), v.smp_inspect())).collect();
        parts.sort();
        format!("{{{}}}", parts.join(", "))
    }
}
impl<T: SmpInspect> SmpInspect for Signal<T> { fn smp_inspect(&self) -> String { format!("Signal({})", self.val.smp_inspect()) } }
impl<T: std::fmt::Debug> SmpInspect for Arena<T> { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl<T: std::fmt::Debug> SmpInspect for DenseArena<T> { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for () { fn smp_inspect(&self) -> String { "()".to_string() } }
impl SmpInspect for Vec2u { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Vec3u { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Sampler { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Tex2D { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Tex3D { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for StorageTex2D { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for PlaneSim { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for DevBuf { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for Command { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for ExecOutcome { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for HttpRequest { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for HttpReply { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for GpuGraphNode { fn smp_inspect(&self) -> String { format!("{:?}", self) } }
impl SmpInspect for JsonVal { fn smp_inspect(&self) -> String { self.to_json() } }
impl SmpInspect for JsonField { fn smp_inspect(&self) -> String { format!("JsonField{{name: {}, value: {}}}", self.name, self.value.to_json()) } }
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

#[derive(Clone, Copy, Debug, Default, PartialEq)] pub struct Sampler { pub linear: bool }
impl Sampler {
    pub fn linear() -> Self { Self { linear: true } }
    pub fn nearest() -> Self { Self { linear: false } }
}

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, PartialEq)]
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
#[derive(Clone, Debug, PartialEq)]
pub struct PlaneSim { pub width: usize, pub active_mask: u128 }
impl PlaneSim {
    pub fn new(width: usize) -> Self {
        assert!(matches!(width, 8 | 16 | 32 | 64), "PLANE_SIZE must be 8, 16, 32, or 64");
        let mask = if width == 64 { u64::MAX as u128 } else { (1u128 << width) - 1 };
        Self { width, active_mask: mask }
    }
    pub fn with_active(width: usize, active_mask: u64) -> Self { Self { width, active_mask: active_mask as u128 } }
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
#[derive(Clone, Debug, PartialEq)]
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

// === @smp-simd-begin ===
// 128-bit vectors: F32x4 F64x2 I32x4 U32x4 I16x8 U8x16 and the masks M32x4 M64x2 M16x8 M8x16.
// Every operation has up to four bodies side by side, and one is picked at compile time:
//   wasm   core::arch::wasm32, when `simd128` is on
//   sse    core::arch::x86_64, SSE2; a body marked `sse41` replaces it when SSE4.1 is on
//   neon   core::arch::aarch64; where an operation has none, the body `any` works on `arr` and `of`
//   any    plain arrays, for every other target and for wasm without `simd128`
// All bodies of one operation give the same bits. A NaN is the one thing the hardware does not agree
// on, so every NaN that leaves a float vector (`lane`, `store`, `to_bits`, `hsum`, `hmin`, `hmax`) is
// written as all ones: 0xffffffff or 0xffffffffffffffff. That costs two instructions, 0x7fc00000 four.
// Mask lanes are always all ones or all zeros; no operation can make another value.
// The `unsafe` blocks are sound on their own: `pick!` calls intrinsics of a target feature that the
// `cfg` on that same `pick!` proves is on for the whole crate, `arr` and `of` convert between a
// 16-byte vector and a 16-byte array, where every bit pattern is a valid value of both, and `window`
// tests its range first.
// This block needs only the trait `SmpInspect` from the rest of the prelude.
#[allow(dead_code, unused_unsafe, unused_imports, unused_macros)]
mod __smp_simd {
    use super::SmpInspect;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    use core::arch::wasm32::*;
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    use core::arch::x86_64::*;
    #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
    use core::arch::aarch64::*;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    macro_rules! pick {
        (wasm: $w:expr, $(sse41: $n:expr,)? sse: $s:expr, $(neon: $o:expr,)? any: $a:expr) => { unsafe { $w } };
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
    macro_rules! pick {
        (wasm: $w:expr, $(sse41: $n:expr,)? sse: $s:expr, neon: $o:expr, any: $a:expr) => { unsafe { $o } };
        (wasm: $w:expr, $(sse41: $n:expr,)? sse: $s:expr, any: $a:expr) => { $a };
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2", target_feature = "sse4.1"))]
    macro_rules! pick {
        (wasm: $w:expr, sse41: $n:expr, sse: $s:expr, $(neon: $o:expr,)? any: $a:expr) => { unsafe { $n } };
        (wasm: $w:expr, sse: $s:expr, $(neon: $o:expr,)? any: $a:expr) => { unsafe { $s } };
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(target_feature = "sse4.1")))]
    macro_rules! pick {
        (wasm: $w:expr, $(sse41: $n:expr,)? sse: $s:expr, $(neon: $o:expr,)? any: $a:expr) => { unsafe { $s } };
    }
    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon", target_endian = "little")
    )))]
    macro_rules! pick {
        (wasm: $w:expr, $(sse41: $n:expr,)? sse: $s:expr, $(neon: $o:expr,)? any: $a:expr) => { $a };
    }

    // What each vector is made of.
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    mod raw {
        use core::arch::wasm32::v128;
        pub type F32x4 = v128; pub type F64x2 = v128; pub type I32x4 = v128; pub type U32x4 = v128; pub type I16x8 = v128;
        pub type U8x16 = v128; pub type M32x4 = v128; pub type M64x2 = v128; pub type M16x8 = v128; pub type M8x16 = v128;
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    mod raw {
        use core::arch::x86_64::{__m128, __m128d, __m128i};
        pub type F32x4 = __m128; pub type F64x2 = __m128d; pub type I32x4 = __m128i; pub type U32x4 = __m128i; pub type I16x8 = __m128i;
        pub type U8x16 = __m128i; pub type M32x4 = __m128i; pub type M64x2 = __m128i; pub type M16x8 = __m128i; pub type M8x16 = __m128i;
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
    mod raw {
        use core::arch::aarch64::{float32x4_t, float64x2_t, int16x8_t, int32x4_t, uint8x16_t, uint16x8_t, uint32x4_t, uint64x2_t};
        pub type F32x4 = float32x4_t; pub type F64x2 = float64x2_t; pub type I32x4 = int32x4_t; pub type U32x4 = uint32x4_t; pub type I16x8 = int16x8_t;
        pub type U8x16 = uint8x16_t; pub type M32x4 = uint32x4_t; pub type M64x2 = uint64x2_t; pub type M16x8 = uint16x8_t; pub type M8x16 = uint8x16_t;
    }
    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon", target_endian = "little")
    )))]
    mod raw {
        pub type F32x4 = [f32; 4]; pub type F64x2 = [f64; 2]; pub type I32x4 = [i32; 4]; pub type U32x4 = [u32; 4]; pub type I16x8 = [i16; 8];
        pub type U8x16 = [u8; 16]; pub type M32x4 = [u32; 4]; pub type M64x2 = [u64; 2]; pub type M16x8 = [u16; 8]; pub type M8x16 = [u8; 16];
    }

    #[inline(always)] fn map<T: Copy, R, const N: usize>(a: [T; N], f: impl Fn(T) -> R) -> [R; N] { core::array::from_fn(|i| f(a[i])) }
    #[inline(always)] fn zip<T: Copy, R, const N: usize>(a: [T; N], b: [T; N], f: impl Fn(T, T) -> R) -> [R; N] { core::array::from_fn(|i| f(a[i], b[i])) }

    #[cold] #[inline(never)]
    fn out_of_range(at: usize, lanes: usize, len: usize) -> ! { panic!("{lanes} vector lanes at index {at} do not fit in a slice of length {len}") }
    // Not `get(at..at + N)`: `at + N` can overflow, and LLVM removes this form from loops much better.
    #[inline(always)] fn fits(at: usize, lanes: usize, len: usize) -> bool { at <= isize::MAX as usize - lanes && at + lanes <= len }
    #[inline(always)] fn window<T, const N: usize>(xs: &[T], at: usize) -> &[T; N] {
        if !fits(at, N, xs.len()) { out_of_range(at, N, xs.len()) }
        unsafe { &*xs.as_ptr().add(at).cast() }
    }
    #[inline(always)] fn window_mut<T, const N: usize>(xs: &mut [T], at: usize) -> &mut [T; N] {
        if !fits(at, N, xs.len()) { out_of_range(at, N, xs.len()) }
        unsafe { &mut *xs.as_mut_ptr().add(at).cast() }
    }
    #[cold] #[inline(never)]
    fn bad_shift(k: u32, bits: u32) -> ! { panic!("shift amount {k} is not below the lane width {bits}") }
    #[inline(always)] fn shift(k: u32, bits: u32) -> u32 { if k >= bits { bad_shift(k, bits) } k }

    // Parts every vector has. `one_nan` gives a scalar the one NaN, `out` does that for a whole vector.
    macro_rules! vector {
        ($v:ident, $t:ident, $n:literal, $name:literal, $($p:ident)+) => {
            #[repr(C, align(16))] #[derive(Clone, Copy)] pub struct $v(raw::$v);
            impl $v {
                #[inline(always)] fn arr(self) -> [$t; $n] { unsafe { core::mem::transmute(self.0) } }
                #[inline(always)] const fn of(a: [$t; $n]) -> Self { Self(unsafe { core::mem::transmute(a) }) }
                #[inline(always)] pub const fn new($($p: $t),+) -> Self { Self::of([$($p),+]) }
                #[inline(always)] pub fn load(xs: &[$t], at: usize) -> Self { Self::of(*window(xs, at)) }
                #[inline(always)] pub fn store(self, xs: &mut [$t], at: usize) { *window_mut(xs, at) = self.out().arr(); }
                /// # Safety: all lanes must be inside `xs`.
                #[inline(always)] pub unsafe fn load_unchecked(xs: &[$t], at: usize) -> Self { Self::of(unsafe { *xs.as_ptr().add(at).cast() }) }
                /// # Safety: all lanes must be inside `xs`.
                #[inline(always)] pub unsafe fn store_unchecked(self, xs: &mut [$t], at: usize) { unsafe { *xs.as_mut_ptr().add(at).cast() = self.out().arr() } }
                #[inline(always)] pub fn lane(self, i: usize) -> $t { Self::one_nan(self.arr()[i]) }
                // For generated code that goes on with plain floats, where a NaN may have any bits.
                #[inline(always)] pub fn __smp_part(self, i: usize) -> $t { self.arr()[i] }
                #[inline(always)] pub fn with_lane(self, i: usize, x: $t) -> Self { let mut a = self.arr(); a[i] = x; Self::of(a) }
            }
            impl PartialEq for $v { #[inline(always)] fn eq(&self, o: &Self) -> bool { self.arr() == o.arr() } }
            impl Default for $v { fn default() -> Self { Self::of([Default::default(); $n]) } }
            impl SmpInspect for $v {
                fn smp_inspect(&self) -> String {
                    let lanes: Vec<String> = self.arr().iter().map(|x| x.to_string()).collect();
                    format!("{}({})", $name, lanes.join(", "))
                }
            }
            impl core::fmt::Debug for $v {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.write_str(&self.smp_inspect()) }
            }
        };
    }
    vector!(F32x4, f32, 4, "f32x4", a b c d);
    vector!(F64x2, f64, 2, "f64x2", a b);
    vector!(I32x4, i32, 4, "i32x4", a b c d);
    vector!(U32x4, u32, 4, "u32x4", a b c d);
    vector!(I16x8, i16, 8, "i16x8", a b c d e f g h);
    vector!(U8x16, u8, 16, "u8x16", a b c d e f g h i j k l m n o p);
    macro_rules! no_nan { ($($v:ident $t:ident;)+) => { $(impl $v {
        #[inline(always)] fn one_nan(x: $t) -> $t { x }
        #[inline(always)] fn out(self) -> Self { self }
    })+ } }
    no_nan!(I32x4 i32; U32x4 u32; I16x8 i16; U8x16 u8;);

    // Masks: the result of a comparison. `bitmask` has lane 0 in bit 0.
    macro_rules! mask {
        ($m:ident, $t:ident, $n:literal, $name:literal, $all_true:ident, $bits_wasm:ident, |$x:ident| $bits_sse:expr, $bits_neon:expr, $count_neon:expr) => {
            #[repr(C, align(16))] #[derive(Clone, Copy)] pub struct $m(raw::$m);
            impl $m {
                #[inline(always)] fn arr(self) -> [$t; $n] { unsafe { core::mem::transmute(self.0) } }
                #[inline(always)] fn of(a: [$t; $n]) -> Self { Self(unsafe { core::mem::transmute(a) }) }
                #[inline(always)] fn ones(a: [bool; $n]) -> Self { Self::of(map(a, |b| if b { $t::MAX } else { 0 })) }
                #[inline(always)] pub fn splat(b: bool) -> Self { Self::ones([b; $n]) }
                #[inline(always)] pub fn lane(self, i: usize) -> bool { self.arr()[i] != 0 }
                #[inline(always)] pub fn bitmask(self) -> u32 {
                    pick!(wasm: $bits_wasm(self.0) as u32, sse: { let $x = self.0; ($bits_sse) as u32 },
                          neon: { let $x = self.0; ($bits_neon) as u32 },
                          any: self.arr().iter().enumerate().fold(0, |acc, (i, x)| acc | ((*x != 0) as u32) << i))
                }
                #[inline(always)] pub fn count(self) -> u32 {
                    pick!(wasm: self.bitmask().count_ones(), sse: self.bitmask().count_ones(), neon: { let $x = self.0; ($count_neon) as u32 }, any: self.bitmask().count_ones())
                }
                #[inline(always)] pub fn any(self) -> bool {
                    pick!(wasm: v128_any_true(self.0), sse: _mm_movemask_epi8(self.0) != 0,
                          neon: vmaxvq_u32(core::mem::transmute(self.0)) != 0, any: self.arr().iter().any(|x| *x != 0))
                }
                #[inline(always)] pub fn all(self) -> bool {
                    pick!(wasm: $all_true(self.0), sse: _mm_movemask_epi8(self.0) == 0xffff,
                          neon: vminvq_u32(core::mem::transmute(self.0)) == !0, any: self.arr().iter().all(|x| *x != 0))
                }
                #[inline(always)] pub fn select<V: SmpSelect<$m>>(self, a: V, b: V) -> V { V::__smp_select(self, a, b) }
            }
            impl PartialEq for $m { #[inline(always)] fn eq(&self, o: &Self) -> bool { self.arr() == o.arr() } }
            impl Default for $m { fn default() -> Self { Self::splat(false) } }
            impl SmpInspect for $m {
                fn smp_inspect(&self) -> String {
                    let lanes: Vec<String> = self.arr().iter().map(|x| (*x != 0).to_string()).collect();
                    format!("{}({})", $name, lanes.join(", "))
                }
            }
            impl core::fmt::Debug for $m {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.write_str(&self.smp_inspect()) }
            }
        };
    }
    mask!(M32x4, u32, 4, "m32x4", u32x4_all_true, u32x4_bitmask, |x| _mm_movemask_ps(_mm_castsi128_ps(x)),
        vaddvq_u32(vandq_u32(x, core::mem::transmute([1u32, 2, 4, 8]))), vaddvq_u32(vshrq_n_u32::<31>(x)));
    mask!(M64x2, u64, 2, "m64x2", u64x2_all_true, u64x2_bitmask, |x| _mm_movemask_pd(_mm_castsi128_pd(x)),
        vaddvq_u64(vandq_u64(x, core::mem::transmute([1u64, 2]))), vaddvq_u64(vshrq_n_u64::<63>(x)));
    mask!(M16x8, u16, 8, "m16x8", u16x8_all_true, u16x8_bitmask, |x| _mm_movemask_epi8(_mm_packs_epi16(x, _mm_setzero_si128())),
        vaddvq_u16(vandq_u16(x, core::mem::transmute([1u16, 2, 4, 8, 16, 32, 64, 128]))), vaddvq_u16(vshrq_n_u16::<15>(x)));
    mask!(M8x16, u8, 16, "m8x16", u8x16_all_true, u8x16_bitmask, |x| _mm_movemask_epi8(x),
        { let b = vandq_u8(x, core::mem::transmute([1u8, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128]));
          vaddv_u8(vget_low_u8(b)) as u32 | (vaddv_u8(vget_high_u8(b)) as u32) << 8 }, vaddvq_u8(vshrq_n_u8::<7>(x)));

    macro_rules! bits { ($($v:ident $nand:ident $nor:ident $nxor:ident $nset1:ident;)+) => { $(impl $v {
        #[inline(always)] pub fn and(self, o: Self) -> Self { Self(pick!(wasm: v128_and(self.0, o.0), sse: _mm_and_si128(self.0, o.0), neon: $nand(self.0, o.0), any: zip(self.0, o.0, |a, b| a & b))) }
        #[inline(always)] pub fn or(self, o: Self) -> Self { Self(pick!(wasm: v128_or(self.0, o.0), sse: _mm_or_si128(self.0, o.0), neon: $nor(self.0, o.0), any: zip(self.0, o.0, |a, b| a | b))) }
        #[inline(always)] pub fn xor(self, o: Self) -> Self { Self(pick!(wasm: v128_xor(self.0, o.0), sse: _mm_xor_si128(self.0, o.0), neon: $nxor(self.0, o.0), any: zip(self.0, o.0, |a, b| a ^ b))) }
        #[inline(always)] pub fn not(self) -> Self { Self(pick!(wasm: v128_not(self.0), sse: _mm_xor_si128(self.0, _mm_set1_epi32(-1)), neon: $nxor(self.0, $nset1(!0)), any: map(self.0, |a| !a))) }
    })+ } }
    bits!(I32x4 vandq_s32 vorrq_s32 veorq_s32 vdupq_n_s32;
          U32x4 vandq_u32 vorrq_u32 veorq_u32 vdupq_n_u32;
          I16x8 vandq_s16 vorrq_s16 veorq_s16 vdupq_n_s16;
          U8x16 vandq_u8 vorrq_u8 veorq_u8 vdupq_n_u8;
          M32x4 vandq_u32 vorrq_u32 veorq_u32 vdupq_n_u32;
          M64x2 vandq_u64 vorrq_u64 veorq_u64 vdupq_n_u64;
          M16x8 vandq_u16 vorrq_u16 veorq_u16 vdupq_n_u16;
          M8x16 vandq_u8 vorrq_u8 veorq_u8 vdupq_n_u8;);

    // `mask.select(a, b)`: lanes of `a` where the mask is true, lanes of `b` where it is false.
    pub trait SmpSelect<M>: Sized { fn __smp_select(m: M, a: Self, b: Self) -> Self; }
    macro_rules! select { ($($v:ident $m:ident $to:ident $from:ident $nsel:ident;)+) => { $(impl SmpSelect<$m> for $v {
        #[inline(always)] fn __smp_select(m: $m, a: Self, b: Self) -> Self {
            Self(pick!(wasm: v128_bitselect(a.0, b.0, m.0),
                sse41: $from(_mm_blendv_epi8($to(b.0), $to(a.0), m.0)),
                sse: $from(_mm_or_si128(_mm_and_si128(m.0, $to(a.0)), _mm_andnot_si128(m.0, $to(b.0)))),
                neon: $nsel(m.0, a.0, b.0),
                any: core::array::from_fn(|i| if m.0[i] != 0 { a.0[i] } else { b.0[i] })))
        }
    })+ } }
    #[inline(always)] fn same<T>(x: T) -> T { x }
    select!(F32x4 M32x4 _mm_castps_si128 _mm_castsi128_ps vbslq_f32; F64x2 M64x2 _mm_castpd_si128 _mm_castsi128_pd vbslq_f64;
            I32x4 M32x4 same same vbslq_s32; U32x4 M32x4 same same vbslq_u32; I16x8 M16x8 same same vbslq_s16; U8x16 M8x16 same same vbslq_u8;);

    // Lanes picked by constants. Code generation passes the literals of `v.swizzle(2, 1, 0, 3)` and
    // `v.shuffle(w, 0, 1, 4, 5)` as const parameters. Lanes of `w` count on from the lanes of `v`.
    macro_rules! lanes { ($v:ident, $n:literal, $wasm:ident, $($i:ident)+) => { impl $v {
        #[inline(always)] pub fn swizzle<$(const $i: usize),+>(self) -> Self {
            const { assert!($($i < $n &&)+ true, "swizzle lane out of range") };
            pick!(wasm: Self($wasm::<$($i),+>(self.0, self.0)), sse: { let a = self.arr(); Self::of([$(a[$i]),+]) }, any: { let a = self.arr(); Self::of([$(a[$i]),+]) })
        }
        #[inline(always)] pub fn shuffle<$(const $i: usize),+>(self, o: Self) -> Self {
            const { assert!($($i < 2 * $n &&)+ true, "shuffle lane out of range") };
            pick!(wasm: Self($wasm::<$($i),+>(self.0, o.0)),
                sse: { let (a, b) = (self.arr(), o.arr()); Self::of([$(if $i < $n { a[$i % $n] } else { b[$i % $n] }),+]) },
                any: { let (a, b) = (self.arr(), o.arr()); Self::of([$(if $i < $n { a[$i % $n] } else { b[$i % $n] }),+]) })
        }
    } } }
    lanes!(F32x4, 4, i32x4_shuffle, A B C D);
    lanes!(F64x2, 2, i64x2_shuffle, A B);
    lanes!(I32x4, 4, i32x4_shuffle, A B C D);
    lanes!(U32x4, 4, i32x4_shuffle, A B C D);
    lanes!(I16x8, 8, i16x8_shuffle, A B C D E F G H);
    lanes!(U8x16, 16, i8x16_shuffle, A B C D E F G H I J K L M N O P);

    // Not `vsqrtq_f32`: LLVM knows that a square root is NaN where its number is below 0, takes `out` for a choice between
    // two NaNs and leaves it out, and then the NaN of the CPU stays.
    #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
    macro_rules! root { ($lanes:literal, $x:expr) => { {
        let x = $x;
        let y;
        core::arch::asm!(concat!("fsqrt {0:v}.", $lanes, ", {1:v}.", $lanes), out(vreg) y, in(vreg) x, options(pure, nomem, nostack, preserves_flags));
        y
    } } }

    // Float vectors. `min`, `max` and `clamp` are lane by lane what `min_f32`, `max_f32` and `clamp_f32`
    // are: `if a < b { a } else { b }`, so a NaN in either operand gives the second one.
    macro_rules! float { ($v:ident, $t:ident, $m:ident, $big:literal, $cast:ident,
        $splat:ident $add:ident $sub:ident $mul:ident $div:ident $neg:ident $abs:ident $sqrt:ident $pmin:ident $pmax:ident
        $floor:ident $ceil:ident $trunc:ident $nearest:ident $eq:ident $ne:ident $lt:ident $le:ident,
        $xset1:ident $xadd:ident $xsub:ident $xmul:ident $xdiv:ident $xxor:ident $xandnot:ident $xsqrt:ident $xmin:ident $xmax:ident
        $xfloor:ident $xceil:ident $xround:ident $xeq:ident $xne:ident $xlt:ident $xle:ident $xbitor:ident $xbitand:ident,
        $nset1:ident $nadd:ident $nsub:ident $nmul:ident $ndiv:ident $nneg:ident $nabs:ident $nsqrt:ident
        $lanes:literal $nfloor:ident $nceil:ident $ntrunc:ident $nnearest:ident $neq:ident $nlt:ident $nle:ident $nsel:ident $nbits:ident $nfrom:ident $nornot:ident) => { impl $v {
        // Not `x.is_nan()`: LLVM takes `sqrt(x) is NaN ? this NaN : sqrt(x)` for `sqrt(x)` and keeps the NaN of the CPU.
        #[inline(always)] fn one_nan(x: $t) -> $t { if x.to_bits() & (!0 >> 1) > $t::INFINITY.to_bits() { $t::from_bits(!0) } else { x } }
        #[inline(always)] fn out(self) -> Self { Self(pick!(wasm: v128_or(self.0, $ne(self.0, self.0)), sse: $xbitor(self.0, $xne(self.0, self.0)), neon: $nfrom($nornot($nbits(self.0), $neq(self.0, self.0))), any: map(self.0, Self::one_nan))) }
        #[inline(always)] pub fn splat(x: $t) -> Self { Self(pick!(wasm: $splat(x), sse: $xset1(x), neon: $nset1(x), any: [x; { 16 / size_of::<$t>() }])) }
        #[inline(always)] pub fn add(self, o: Self) -> Self { Self(pick!(wasm: $add(self.0, o.0), sse: $xadd(self.0, o.0), neon: $nadd(self.0, o.0), any: zip(self.0, o.0, |a, b| a + b))) }
        #[inline(always)] pub fn sub(self, o: Self) -> Self { Self(pick!(wasm: $sub(self.0, o.0), sse: $xsub(self.0, o.0), neon: $nsub(self.0, o.0), any: zip(self.0, o.0, |a, b| a - b))) }
        #[inline(always)] pub fn mul(self, o: Self) -> Self { Self(pick!(wasm: $mul(self.0, o.0), sse: $xmul(self.0, o.0), neon: $nmul(self.0, o.0), any: zip(self.0, o.0, |a, b| a * b))) }
        #[inline(always)] pub fn div(self, o: Self) -> Self { Self(pick!(wasm: $div(self.0, o.0), sse: $xdiv(self.0, o.0), neon: $ndiv(self.0, o.0), any: zip(self.0, o.0, |a, b| a / b))) }
        #[inline(always)] pub fn neg(self) -> Self { Self(pick!(wasm: $neg(self.0), sse: $xxor(self.0, $xset1(-0.0)), neon: $nneg(self.0), any: map(self.0, |a| -a))) }
        #[inline(always)] pub fn abs(self) -> Self { Self(pick!(wasm: $abs(self.0), sse: $xandnot($xset1(-0.0), self.0), neon: $nabs(self.0), any: map(self.0, |a| a.abs()))) }
        #[inline(always)] pub fn sqrt(self) -> Self { Self(pick!(wasm: $sqrt(self.0), sse: $xsqrt(self.0), neon: $nsqrt!($lanes, self.0), any: map(self.0, |a| a.sqrt()))) }
        #[inline(always)] pub fn min(self, o: Self) -> Self { Self(pick!(wasm: $pmin(o.0, self.0), sse: $xmin(self.0, o.0), neon: $nsel($nlt(self.0, o.0), self.0, o.0), any: zip(self.0, o.0, |a, b| if a < b { a } else { b }))) }
        #[inline(always)] pub fn max(self, o: Self) -> Self { Self(pick!(wasm: $pmax(o.0, self.0), sse: $xmax(self.0, o.0), neon: $nsel($nlt(o.0, self.0), self.0, o.0), any: zip(self.0, o.0, |a, b| if a > b { a } else { b }))) }
        #[inline(always)] pub fn clamp(self, lo: Self, hi: Self) -> Self { hi.min(lo.max(self)) }
        #[inline(always)] pub fn eq(self, o: Self) -> $m { pick!(wasm: $m($eq(self.0, o.0)), sse: $m($cast($xeq(self.0, o.0))), neon: $m($neq(self.0, o.0)), any: $m::ones(zip(self.0, o.0, |a, b| a == b))) }
        #[inline(always)] pub fn ne(self, o: Self) -> $m { pick!(wasm: $m($ne(self.0, o.0)), sse: $m($cast($xne(self.0, o.0))), neon: self.eq(o).not(), any: $m::ones(zip(self.0, o.0, |a, b| a != b))) }
        #[inline(always)] pub fn lt(self, o: Self) -> $m { pick!(wasm: $m($lt(self.0, o.0)), sse: $m($cast($xlt(self.0, o.0))), neon: $m($nlt(self.0, o.0)), any: $m::ones(zip(self.0, o.0, |a, b| a < b))) }
        #[inline(always)] pub fn le(self, o: Self) -> $m { pick!(wasm: $m($le(self.0, o.0)), sse: $m($cast($xle(self.0, o.0))), neon: $m($nle(self.0, o.0)), any: $m::ones(zip(self.0, o.0, |a, b| a <= b))) }
        #[inline(always)] pub fn gt(self, o: Self) -> $m { o.lt(self) }
        #[inline(always)] pub fn ge(self, o: Self) -> $m { o.le(self) }
        #[inline(always)] pub fn floor(self) -> Self { pick!(wasm: Self($floor(self.0)), sse41: Self($xfloor(self.0)), sse: { let t = self.nearest(); t.sub(t.gt(self).select(Self::splat(1.0), Self::splat(0.0))) }, neon: Self($nfloor(self.0)), any: Self(map(self.0, |a| a.floor()))) }
        #[inline(always)] pub fn ceil(self) -> Self { pick!(wasm: Self($ceil(self.0)), sse41: Self($xceil(self.0)), sse: self.neg().floor().neg(), neon: Self($nceil(self.0)), any: Self(map(self.0, |a| a.ceil()))) }
        #[inline(always)] pub fn trunc(self) -> Self { pick!(wasm: Self($trunc(self.0)), sse41: Self($xround::<{ _MM_FROUND_TO_ZERO | _MM_FROUND_NO_EXC }>(self.0)), sse: self.abs().floor().signed_as(self), neon: Self($ntrunc(self.0)), any: Self(map(self.0, |a| a.trunc()))) }
        #[inline(always)] pub fn round_even(self) -> Self { pick!(wasm: Self($nearest(self.0)), sse41: Self($xround::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(self.0)), sse: self.nearest(), neon: Self($nnearest(self.0)), any: self.nearest()) }
        // Adding 2^23 (f32) or 2^52 (f64) leaves no room for a fraction, so the sum is rounded to an
        // integer, ties to even. Larger values are integers already, and NaN fails the comparison.
        #[inline(always)] fn nearest(self) -> Self {
            let (m, big) = (self.abs(), Self::splat($big));
            m.lt(big).select(m.add(big).sub(big).signed_as(self), self)
        }
        // For a vector without sign bits: takes the sign bits of `o`.
        #[inline(always)] fn signed_as(self, o: Self) -> Self {
            pick!(wasm: Self(v128_or(self.0, v128_and(o.0, $splat(-0.0)))), sse: Self($xbitor(self.0, $xbitand(o.0, $xset1(-0.0)))), neon: Self($nsel($nbits($nset1(-0.0)), o.0, self.0)), any: Self(zip(self.0, o.0, |a, b| a.copysign(b))))
        }
    } } }
    float!(F32x4, f32, M32x4, 8388608.0, _mm_castps_si128,
        f32x4_splat f32x4_add f32x4_sub f32x4_mul f32x4_div f32x4_neg f32x4_abs f32x4_sqrt f32x4_pmin f32x4_pmax
        f32x4_floor f32x4_ceil f32x4_trunc f32x4_nearest f32x4_eq f32x4_ne f32x4_lt f32x4_le,
        _mm_set1_ps _mm_add_ps _mm_sub_ps _mm_mul_ps _mm_div_ps _mm_xor_ps _mm_andnot_ps _mm_sqrt_ps _mm_min_ps _mm_max_ps
        _mm_floor_ps _mm_ceil_ps _mm_round_ps _mm_cmpeq_ps _mm_cmpneq_ps _mm_cmplt_ps _mm_cmple_ps _mm_or_ps _mm_and_ps,
        vdupq_n_f32 vaddq_f32 vsubq_f32 vmulq_f32 vdivq_f32 vnegq_f32 vabsq_f32 root
        "4s" vrndmq_f32 vrndpq_f32 vrndq_f32 vrndnq_f32 vceqq_f32 vcltq_f32 vcleq_f32 vbslq_f32 vreinterpretq_u32_f32 vreinterpretq_f32_u32 vornq_u32);
    float!(F64x2, f64, M64x2, 4503599627370496.0, _mm_castpd_si128,
        f64x2_splat f64x2_add f64x2_sub f64x2_mul f64x2_div f64x2_neg f64x2_abs f64x2_sqrt f64x2_pmin f64x2_pmax
        f64x2_floor f64x2_ceil f64x2_trunc f64x2_nearest f64x2_eq f64x2_ne f64x2_lt f64x2_le,
        _mm_set1_pd _mm_add_pd _mm_sub_pd _mm_mul_pd _mm_div_pd _mm_xor_pd _mm_andnot_pd _mm_sqrt_pd _mm_min_pd _mm_max_pd
        _mm_floor_pd _mm_ceil_pd _mm_round_pd _mm_cmpeq_pd _mm_cmpneq_pd _mm_cmplt_pd _mm_cmple_pd _mm_or_pd _mm_and_pd,
        vdupq_n_f64 vaddq_f64 vsubq_f64 vmulq_f64 vdivq_f64 vnegq_f64 vabsq_f64 root
        "2d" vrndmq_f64 vrndpq_f64 vrndq_f64 vrndnq_f64 vceqq_f64 vcltq_f64 vcleq_f64 vbslq_f64 vreinterpretq_u64_f64 vreinterpretq_f64_u64 vornq_u64);

    // One rounding, computed the same way everywhere. The product of two f32 is exact in f64; the sum
    // is then rounded to odd, which makes the last rounding to f32 the only one that counts.
    #[inline(always)] fn fused(a: f32, b: f32, c: f32) -> f32 {
        if cfg!(any(target_feature = "fma", target_arch = "aarch64")) { return a.mul_add(b, c); }
        let (p, c) = (a as f64 * b as f64, c as f64);
        let s = p + c;
        let from_c = s - p;
        let err = (p - (s - from_c)) + (c - from_c);
        let bits = s.to_bits();
        let inexact = (err < 0.0) | (err > 0.0);
        let odd = if (err > 0.0) == (s > 0.0) { bits.wrapping_add(1) } else { bits.wrapping_sub(1) };
        f64::from_bits(if inexact & (bits & 1 == 0) { odd } else { bits }) as f32
    }
    impl F32x4 {
        #[inline(always)] pub fn fma(self, b: Self, c: Self) -> Self {
            let each = || { let (a, b, c) = (self.arr(), b.arr(), c.arr()); Self::of(core::array::from_fn(|i| fused(a[i], b[i], c[i]))) };
            pick!(wasm: each(), sse: each(), neon: Self(vfmaq_f32(c.0, self.0, b.0)), any: each())
        }
        #[inline(always)] pub fn hsum(self) -> f32 {
            let sum = || { let [a, b, c, d] = self.arr(); (a + b) + (c + d) };
            Self::one_nan(pick!(wasm: sum(), sse: sum(), neon: vaddvq_f32(self.0), any: sum()))
        }
        #[inline(always)] pub fn hmin(self) -> f32 { let t = self.swizzle::<0, 2, 0, 2>().min(self.swizzle::<1, 3, 1, 3>()); t.min(t.swizzle::<1, 1, 1, 1>()).lane(0) }
        #[inline(always)] pub fn hmax(self) -> f32 { let t = self.swizzle::<0, 2, 0, 2>().max(self.swizzle::<1, 3, 1, 3>()); t.max(t.swizzle::<1, 1, 1, 1>()).lane(0) }
        // Toward zero. Too large or too small gives the nearest i32, NaN gives 0: the same as `x as i32`.
        #[inline(always)] pub fn to_i32(self) -> I32x4 {
            I32x4(pick!(wasm: i32x4_trunc_sat_f32x4(self.0),
                // cvttps2dq gives 0x80000000 for every lane it cannot convert; all ones flips that to i32::MAX.
                sse: { let high = _mm_castps_si128(_mm_cmpge_ps(self.0, _mm_set1_ps(2147483648.0)));
                       _mm_and_si128(_mm_xor_si128(_mm_cvttps_epi32(self.0), high), self.eq(self).0) },
                neon: vcvtq_s32_f32(self.0),
                any: map(self.0, |a| a as i32)))
        }
        #[inline(always)] pub fn to_bits(self) -> U32x4 { U32x4(pick!(wasm: self.out().0, sse: _mm_castps_si128(self.out().0), neon: vreinterpretq_u32_f32(self.out().0), any: map(self.out().0, |a| a.to_bits()))) }
        #[inline(always)] pub fn from_bits(b: U32x4) -> Self { Self(pick!(wasm: b.0, sse: _mm_castsi128_ps(b.0), neon: vreinterpretq_f32_u32(b.0), any: map(b.0, f32::from_bits))) }
        #[inline(always)] pub fn widen_lo(self) -> F64x2 { F64x2(pick!(wasm: f64x2_promote_low_f32x4(self.0), sse: _mm_cvtps_pd(self.0), neon: vcvt_f64_f32(vget_low_f32(self.0)), any: [self.0[0] as f64, self.0[1] as f64])) }
        #[inline(always)] pub fn widen_hi(self) -> F64x2 { self.swizzle::<2, 3, 2, 3>().widen_lo() }
        #[inline(always)] pub fn narrow(lo: F64x2, hi: F64x2) -> Self {
            // `|`, because LLVM turns a shuffle of the two halves into four conversions of one number.
            Self(pick!(wasm: { let h = f32x4_demote_f64x2_zero(hi.0); v128_or(f32x4_demote_f64x2_zero(lo.0), i64x2_shuffle::<1, 0>(h, h)) },
                sse: _mm_movelh_ps(_mm_cvtpd_ps(lo.0), _mm_cvtpd_ps(hi.0)),
                neon: vcvt_high_f32_f64(vcvt_f32_f64(lo.0), hi.0),
                any: [lo.0[0] as f32, lo.0[1] as f32, hi.0[0] as f32, hi.0[1] as f32]))
        }
    }
    impl F64x2 {
        #[inline(always)] pub fn hsum(self) -> f64 { let [a, b] = self.arr(); Self::one_nan(a + b) }
        #[inline(always)] pub fn hmin(self) -> f64 { self.min(self.swizzle::<1, 1>()).lane(0) }
        #[inline(always)] pub fn hmax(self) -> f64 { self.max(self.swizzle::<1, 1>()).lane(0) }
    }

    // Integer vectors. `add`, `sub`, `mul`, `neg` and `abs` wrap around; `sat_add` and `sat_sub` do not.
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    #[inline(always)] fn mullo32(a: __m128i, b: __m128i) -> __m128i {
        unsafe {
            let even = _mm_mul_epu32(a, b);
            let odd = _mm_mul_epu32(_mm_srli_epi64::<32>(a), _mm_srli_epi64::<32>(b));
            _mm_unpacklo_epi32(_mm_shuffle_epi32::<0b00_00_10_00>(even), _mm_shuffle_epi32::<0b00_00_10_00>(odd))
        }
    }
    macro_rules! int { ($v:ident $t:ident $m:ident, $splat:ident $add:ident $sub:ident $eq:ident $lt:ident,
        $xset1:ident $ux:ident $xadd:ident $xsub:ident $xeq:ident, |$a:ident, $b:ident| $xlt:expr,
        $nset1:ident $nadd:ident $nsub:ident $neq:ident $nlt:ident) => { impl $v {
        #[inline(always)] pub fn splat(x: $t) -> Self { Self(pick!(wasm: $splat(x), sse: $xset1(x as $ux), neon: $nset1(x), any: [x; { 16 / size_of::<$t>() }])) }
        #[inline(always)] pub fn add(self, o: Self) -> Self { Self(pick!(wasm: $add(self.0, o.0), sse: $xadd(self.0, o.0), neon: $nadd(self.0, o.0), any: zip(self.0, o.0, $t::wrapping_add))) }
        #[inline(always)] pub fn sub(self, o: Self) -> Self { Self(pick!(wasm: $sub(self.0, o.0), sse: $xsub(self.0, o.0), neon: $nsub(self.0, o.0), any: zip(self.0, o.0, $t::wrapping_sub))) }
        #[inline(always)] pub fn eq(self, o: Self) -> $m { pick!(wasm: $m($eq(self.0, o.0)), sse: $m($xeq(self.0, o.0)), neon: $m($neq(self.0, o.0)), any: $m::ones(zip(self.0, o.0, |a, b| a == b))) }
        #[inline(always)] pub fn ne(self, o: Self) -> $m { self.eq(o).not() }
        #[inline(always)] pub fn lt(self, o: Self) -> $m { pick!(wasm: $m($lt(self.0, o.0)), sse: { let ($a, $b) = (self.0, o.0); $m($xlt) }, neon: $m($nlt(self.0, o.0)), any: $m::ones(zip(self.0, o.0, |a, b| a < b))) }
        #[inline(always)] pub fn gt(self, o: Self) -> $m { o.lt(self) }
        #[inline(always)] pub fn le(self, o: Self) -> $m { o.lt(self).not() }
        #[inline(always)] pub fn ge(self, o: Self) -> $m { self.lt(o).not() }
    } } }
    int!(I32x4 i32 M32x4, i32x4_splat i32x4_add i32x4_sub i32x4_eq i32x4_lt, _mm_set1_epi32 i32 _mm_add_epi32 _mm_sub_epi32 _mm_cmpeq_epi32, |a, b| _mm_cmplt_epi32(a, b),
        vdupq_n_s32 vaddq_s32 vsubq_s32 vceqq_s32 vcltq_s32);
    int!(U32x4 u32 M32x4, u32x4_splat i32x4_add i32x4_sub i32x4_eq u32x4_lt, _mm_set1_epi32 i32 _mm_add_epi32 _mm_sub_epi32 _mm_cmpeq_epi32,
        |a, b| { let flip = _mm_set1_epi32(i32::MIN); _mm_cmplt_epi32(_mm_xor_si128(a, flip), _mm_xor_si128(b, flip)) },
        vdupq_n_u32 vaddq_u32 vsubq_u32 vceqq_u32 vcltq_u32);
    int!(I16x8 i16 M16x8, i16x8_splat i16x8_add i16x8_sub i16x8_eq i16x8_lt, _mm_set1_epi16 i16 _mm_add_epi16 _mm_sub_epi16 _mm_cmpeq_epi16, |a, b| _mm_cmplt_epi16(a, b),
        vdupq_n_s16 vaddq_s16 vsubq_s16 vceqq_s16 vcltq_s16);
    int!(U8x16 u8 M8x16, u8x16_splat i8x16_add i8x16_sub i8x16_eq u8x16_lt, _mm_set1_epi8 i8 _mm_add_epi8 _mm_sub_epi8 _mm_cmpeq_epi8,
        |a, b| _mm_xor_si128(_mm_cmpeq_epi8(_mm_min_epu8(b, a), b), _mm_set1_epi32(-1)),
        vdupq_n_u8 vaddq_u8 vsubq_u8 vceqq_u8 vcltq_u8);

    macro_rules! int32 { ($($v:ident $t:ident, $min:ident $max:ident $shr:ident, $xmin:ident $xmax:ident $xshr:ident,
        $nmul:ident $nmin:ident $nmax:ident $nshift:ident $nsum:ident $nleast:ident $nmost:ident;)+) => { $(impl $v {
        #[inline(always)] pub fn mul(self, o: Self) -> Self { Self(pick!(wasm: i32x4_mul(self.0, o.0), sse41: _mm_mullo_epi32(self.0, o.0), sse: mullo32(self.0, o.0), neon: $nmul(self.0, o.0), any: zip(self.0, o.0, $t::wrapping_mul))) }
        #[inline(always)] pub fn min(self, o: Self) -> Self { pick!(wasm: Self($min(self.0, o.0)), sse41: Self($xmin(self.0, o.0)), sse: self.lt(o).select(self, o), neon: Self($nmin(self.0, o.0)), any: Self(zip(self.0, o.0, $t::min))) }
        #[inline(always)] pub fn max(self, o: Self) -> Self { pick!(wasm: Self($max(self.0, o.0)), sse41: Self($xmax(self.0, o.0)), sse: o.lt(self).select(self, o), neon: Self($nmax(self.0, o.0)), any: Self(zip(self.0, o.0, $t::max))) }
        #[inline(always)] pub fn shl(self, k: u32) -> Self { let k = shift(k, 32); Self(pick!(wasm: i32x4_shl(self.0, k), sse: _mm_sll_epi32(self.0, _mm_cvtsi32_si128(k as i32)), neon: $nshift(self.0, vdupq_n_s32(k as i32)), any: map(self.0, |a| a << k))) }
        #[inline(always)] pub fn shr(self, k: u32) -> Self { let k = shift(k, 32); Self(pick!(wasm: $shr(self.0, k), sse: $xshr(self.0, _mm_cvtsi32_si128(k as i32)), neon: $nshift(self.0, vdupq_n_s32(-(k as i32))), any: map(self.0, |a| a >> k))) }
        #[inline(always)] pub fn hsum(self) -> $t {
            let sum = || { let [a, b, c, d] = self.arr(); a.wrapping_add(b).wrapping_add(c.wrapping_add(d)) };
            pick!(wasm: sum(), sse: sum(), neon: $nsum(self.0), any: sum())
        }
        #[inline(always)] pub fn hmin(self) -> $t {
            let min = || { let t = self.min(self.swizzle::<2, 3, 2, 3>()); t.min(t.swizzle::<1, 1, 1, 1>()).lane(0) };
            pick!(wasm: min(), sse: min(), neon: $nleast(self.0), any: min())
        }
        #[inline(always)] pub fn hmax(self) -> $t {
            let max = || { let t = self.max(self.swizzle::<2, 3, 2, 3>()); t.max(t.swizzle::<1, 1, 1, 1>()).lane(0) };
            pick!(wasm: max(), sse: max(), neon: $nmost(self.0), any: max())
        }
    })+ } }
    int32!(I32x4 i32, i32x4_min i32x4_max i32x4_shr, _mm_min_epi32 _mm_max_epi32 _mm_sra_epi32,
           vmulq_s32 vminq_s32 vmaxq_s32 vshlq_s32 vaddvq_s32 vminvq_s32 vmaxvq_s32;
           U32x4 u32, u32x4_min u32x4_max u32x4_shr, _mm_min_epu32 _mm_max_epu32 _mm_srl_epi32,
           vmulq_u32 vminq_u32 vmaxq_u32 vshlq_u32 vaddvq_u32 vminvq_u32 vmaxvq_u32;);
    impl I32x4 {
        #[inline(always)] pub fn neg(self) -> Self { Self(pick!(wasm: i32x4_neg(self.0), sse: _mm_sub_epi32(_mm_setzero_si128(), self.0), neon: vnegq_s32(self.0), any: map(self.0, i32::wrapping_neg))) }
        #[inline(always)] pub fn abs(self) -> Self { Self(pick!(wasm: i32x4_abs(self.0), sse: { let s = _mm_srai_epi32::<31>(self.0); _mm_sub_epi32(_mm_xor_si128(self.0, s), s) }, neon: vabsq_s32(self.0), any: map(self.0, i32::wrapping_abs))) }
        #[inline(always)] pub fn to_f32(self) -> F32x4 { F32x4(pick!(wasm: f32x4_convert_i32x4(self.0), sse: _mm_cvtepi32_ps(self.0), neon: vcvtq_f32_s32(self.0), any: map(self.0, |a| a as f32))) }
        #[inline(always)] pub fn to_u32(self) -> U32x4 { U32x4(pick!(wasm: self.0, sse: self.0, neon: vreinterpretq_u32_s32(self.0), any: map(self.0, |a| a as u32))) }
    }
    impl U32x4 {
        #[inline(always)] pub fn rotate_left(self, k: u32) -> Self { let k = k % 32; if k == 0 { self } else { self.shl(k).or(self.shr(32 - k)) } }
        #[inline(always)] pub fn to_i32(self) -> I32x4 { I32x4(pick!(wasm: self.0, sse: self.0, neon: vreinterpretq_s32_u32(self.0), any: map(self.0, |a| a as i32))) }
        // Little-endian on every target.
        #[inline(always)] pub fn to_bytes(self) -> U8x16 { U8x16(pick!(wasm: self.0, sse: self.0, neon: vreinterpretq_u8_u32(self.0), any: core::array::from_fn(|i| self.0[i / 4].to_le_bytes()[i % 4]))) }
        #[inline(always)] pub fn from_bytes(b: U8x16) -> Self { Self(pick!(wasm: b.0, sse: b.0, neon: vreinterpretq_u32_u8(b.0), any: core::array::from_fn(|i| u32::from_le_bytes([b.0[4 * i], b.0[4 * i + 1], b.0[4 * i + 2], b.0[4 * i + 3]])))) }
    }

    impl I16x8 {
        #[inline(always)] pub fn mul(self, o: Self) -> Self { Self(pick!(wasm: i16x8_mul(self.0, o.0), sse: _mm_mullo_epi16(self.0, o.0), neon: vmulq_s16(self.0, o.0), any: zip(self.0, o.0, i16::wrapping_mul))) }
        #[inline(always)] pub fn neg(self) -> Self { Self(pick!(wasm: i16x8_neg(self.0), sse: _mm_sub_epi16(_mm_setzero_si128(), self.0), neon: vnegq_s16(self.0), any: map(self.0, i16::wrapping_neg))) }
        #[inline(always)] pub fn abs(self) -> Self { Self(pick!(wasm: i16x8_abs(self.0), sse: { let s = _mm_srai_epi16::<15>(self.0); _mm_sub_epi16(_mm_xor_si128(self.0, s), s) }, neon: vabsq_s16(self.0), any: map(self.0, i16::wrapping_abs))) }
        #[inline(always)] pub fn min(self, o: Self) -> Self { Self(pick!(wasm: i16x8_min(self.0, o.0), sse: _mm_min_epi16(self.0, o.0), neon: vminq_s16(self.0, o.0), any: zip(self.0, o.0, i16::min))) }
        #[inline(always)] pub fn max(self, o: Self) -> Self { Self(pick!(wasm: i16x8_max(self.0, o.0), sse: _mm_max_epi16(self.0, o.0), neon: vmaxq_s16(self.0, o.0), any: zip(self.0, o.0, i16::max))) }
        #[inline(always)] pub fn sat_add(self, o: Self) -> Self { Self(pick!(wasm: i16x8_add_sat(self.0, o.0), sse: _mm_adds_epi16(self.0, o.0), neon: vqaddq_s16(self.0, o.0), any: zip(self.0, o.0, i16::saturating_add))) }
        #[inline(always)] pub fn sat_sub(self, o: Self) -> Self { Self(pick!(wasm: i16x8_sub_sat(self.0, o.0), sse: _mm_subs_epi16(self.0, o.0), neon: vqsubq_s16(self.0, o.0), any: zip(self.0, o.0, i16::saturating_sub))) }
        #[inline(always)] pub fn shl(self, k: u32) -> Self { let k = shift(k, 16); Self(pick!(wasm: i16x8_shl(self.0, k), sse: _mm_sll_epi16(self.0, _mm_cvtsi32_si128(k as i32)), neon: vshlq_s16(self.0, vdupq_n_s16(k as i16)), any: map(self.0, |a| a << k))) }
        #[inline(always)] pub fn shr(self, k: u32) -> Self { let k = shift(k, 16); Self(pick!(wasm: i16x8_shr(self.0, k), sse: _mm_sra_epi16(self.0, _mm_cvtsi32_si128(k as i32)), neon: vshlq_s16(self.0, vdupq_n_s16(-(k as i16))), any: map(self.0, |a| a >> k))) }
        // Shifts in zeros, for lanes that hold unsigned 16-bit values.
        #[inline(always)] pub fn ushr(self, k: u32) -> Self { let k = shift(k, 16); Self(pick!(wasm: u16x8_shr(self.0, k), sse: _mm_srl_epi16(self.0, _mm_cvtsi32_si128(k as i32)), neon: vreinterpretq_s16_u16(vshlq_u16(vreinterpretq_u16_s16(self.0), vdupq_n_s16(-(k as i16)))), any: map(self.0, |a| ((a as u16) >> k) as i16))) }
        // [a0*b0 + a1*b1, a2*b2 + a3*b3, ...], exact except that four times i16::MIN wraps.
        #[inline(always)] pub fn dot(self, o: Self) -> I32x4 {
            I32x4(pick!(wasm: i32x4_dot_i16x8(self.0, o.0), sse: _mm_madd_epi16(self.0, o.0),
                neon: vpaddq_s32(vmull_s16(vget_low_s16(self.0), vget_low_s16(o.0)), vmull_high_s16(self.0, o.0)),
                any: core::array::from_fn(|i| (self.0[2 * i] as i32 * o.0[2 * i] as i32).wrapping_add(self.0[2 * i + 1] as i32 * o.0[2 * i + 1] as i32))))
        }
        #[inline(always)] pub fn widen_lo(self) -> I32x4 { I32x4(pick!(wasm: i32x4_extend_low_i16x8(self.0), sse: _mm_srai_epi32::<16>(_mm_unpacklo_epi16(self.0, self.0)), neon: vmovl_s16(vget_low_s16(self.0)), any: core::array::from_fn(|i| self.0[i] as i32))) }
        #[inline(always)] pub fn widen_hi(self) -> I32x4 { I32x4(pick!(wasm: i32x4_extend_high_i16x8(self.0), sse: _mm_srai_epi32::<16>(_mm_unpackhi_epi16(self.0, self.0)), neon: vmovl_high_s16(self.0), any: core::array::from_fn(|i| self.0[i + 4] as i32))) }
        #[inline(always)] pub fn narrow(lo: I32x4, hi: I32x4) -> Self {
            Self(pick!(wasm: i16x8_narrow_i32x4(lo.0, hi.0), sse: _mm_packs_epi32(lo.0, hi.0),
                neon: vqmovn_high_s32(vqmovn_s32(lo.0), hi.0),
                any: core::array::from_fn(|i| (if i < 4 { lo.0[i] } else { hi.0[i - 4] }).clamp(-32768, 32767) as i16)))
        }
        #[inline(always)] pub fn hsum(self) -> i32 { pick!(wasm: self.dot(Self::splat(1)).hsum(), sse: self.dot(Self::splat(1)).hsum(), neon: vaddlvq_s16(self.0), any: self.dot(Self::splat(1)).hsum()) }
        #[inline(always)] pub fn hmin(self) -> i16 {
            let min = || { let t = self.min(self.swizzle::<4, 5, 6, 7, 4, 5, 6, 7>()); let t = t.min(t.swizzle::<2, 3, 2, 3, 2, 3, 2, 3>()); t.min(t.swizzle::<1, 1, 1, 1, 1, 1, 1, 1>()).lane(0) };
            pick!(wasm: min(), sse: min(), neon: vminvq_s16(self.0), any: min())
        }
        #[inline(always)] pub fn hmax(self) -> i16 { !self.not().hmin() }
    }

    impl U8x16 {
        #[inline(always)] pub fn min(self, o: Self) -> Self { Self(pick!(wasm: u8x16_min(self.0, o.0), sse: _mm_min_epu8(self.0, o.0), neon: vminq_u8(self.0, o.0), any: zip(self.0, o.0, u8::min))) }
        #[inline(always)] pub fn max(self, o: Self) -> Self { Self(pick!(wasm: u8x16_max(self.0, o.0), sse: _mm_max_epu8(self.0, o.0), neon: vmaxq_u8(self.0, o.0), any: zip(self.0, o.0, u8::max))) }
        #[inline(always)] pub fn sat_add(self, o: Self) -> Self { Self(pick!(wasm: u8x16_add_sat(self.0, o.0), sse: _mm_adds_epu8(self.0, o.0), neon: vqaddq_u8(self.0, o.0), any: zip(self.0, o.0, u8::saturating_add))) }
        #[inline(always)] pub fn sat_sub(self, o: Self) -> Self { Self(pick!(wasm: u8x16_sub_sat(self.0, o.0), sse: _mm_subs_epu8(self.0, o.0), neon: vqsubq_u8(self.0, o.0), any: zip(self.0, o.0, u8::saturating_sub))) }
        // (a + b + 1) / 2, without overflow.
        #[inline(always)] pub fn avg(self, o: Self) -> Self { Self(pick!(wasm: u8x16_avgr(self.0, o.0), sse: _mm_avg_epu8(self.0, o.0), neon: vrhaddq_u8(self.0, o.0), any: zip(self.0, o.0, |a, b| ((a as u16 + b as u16 + 1) >> 1) as u8))) }
        #[inline(always)] pub fn widen_lo(self) -> I16x8 { I16x8(pick!(wasm: i16x8_extend_low_u8x16(self.0), sse: _mm_unpacklo_epi8(self.0, _mm_setzero_si128()), neon: vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(self.0))), any: core::array::from_fn(|i| self.0[i] as i16))) }
        #[inline(always)] pub fn widen_hi(self) -> I16x8 { I16x8(pick!(wasm: i16x8_extend_high_u8x16(self.0), sse: _mm_unpackhi_epi8(self.0, _mm_setzero_si128()), neon: vreinterpretq_s16_u16(vmovl_high_u8(self.0)), any: core::array::from_fn(|i| self.0[i + 8] as i16))) }
        #[inline(always)] pub fn narrow(lo: I16x8, hi: I16x8) -> Self {
            Self(pick!(wasm: u8x16_narrow_i16x8(lo.0, hi.0), sse: _mm_packus_epi16(lo.0, hi.0),
                neon: vqmovun_high_s16(vqmovun_s16(lo.0), hi.0),
                any: core::array::from_fn(|i| (if i < 8 { lo.0[i] } else { hi.0[i - 8] }).clamp(0, 255) as u8)))
        }
        #[inline(always)] pub fn hsum(self) -> u32 {
            pick!(wasm: { let t = U32x4(u32x4_extadd_pairwise_u16x8(u16x8_extadd_pairwise_u8x16(self.0))); t.hsum() },
                sse: { let t = _mm_sad_epu8(self.0, _mm_setzero_si128()); (_mm_cvtsi128_si32(t) + _mm_extract_epi16::<4>(t)) as u32 },
                neon: vaddlvq_u8(self.0) as u32,
                any: self.0.iter().map(|x| *x as u32).sum())
        }
        #[inline(always)] pub fn hmin(self) -> u8 {
            let min = || {
                let t = self.min(self.swizzle::<8, 9, 10, 11, 12, 13, 14, 15, 8, 9, 10, 11, 12, 13, 14, 15>());
                let t = t.min(t.swizzle::<4, 5, 6, 7, 4, 5, 6, 7, 4, 5, 6, 7, 4, 5, 6, 7>());
                let t = t.min(t.swizzle::<2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3>());
                t.min(t.swizzle::<1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1>()).lane(0)
            };
            pick!(wasm: min(), sse: min(), neon: vminvq_u8(self.0), any: min())
        }
        #[inline(always)] pub fn hmax(self) -> u8 { !self.not().hmin() }
    }

    // The operators are the methods above. A number beside a vector stands for a vector full of it.
    macro_rules! operator { ($Op:ident $op:ident $Set:ident $set:ident $of:ident: $($v:ident $($t:ident)?,)+) => { $(
        impl core::ops::$Op for $v { type Output = $v; #[inline(always)] fn $op(self, o: $v) -> $v { $v::$of(self, o) } }
        impl core::ops::$Set for $v { #[inline(always)] fn $set(&mut self, o: $v) { *self = $v::$of(*self, o); } }
        $(impl core::ops::$Op<$t> for $v { type Output = $v; #[inline(always)] fn $op(self, x: $t) -> $v { $v::$of(self, $v::splat(x)) } }
        impl core::ops::$Op<$v> for $t { type Output = $v; #[inline(always)] fn $op(self, o: $v) -> $v { $v::$of($v::splat(self), o) } }
        impl core::ops::$Set<$t> for $v { #[inline(always)] fn $set(&mut self, x: $t) { *self = $v::$of(*self, $v::splat(x)); } })?
    )+ } }
    operator!(Add add AddAssign add_assign add: F32x4 f32, F64x2 f64,);
    operator!(Sub sub SubAssign sub_assign sub: F32x4 f32, F64x2 f64,);
    operator!(Mul mul MulAssign mul_assign mul: F32x4 f32, F64x2 f64,);
    operator!(Div div DivAssign div_assign div: F32x4 f32, F64x2 f64,);
    operator!(BitAnd bitand BitAndAssign bitand_assign and: I32x4 i32, U32x4 u32, I16x8 i16, U8x16 u8, M32x4, M64x2, M16x8, M8x16,);
    operator!(BitOr bitor BitOrAssign bitor_assign or: I32x4 i32, U32x4 u32, I16x8 i16, U8x16 u8, M32x4, M64x2, M16x8, M8x16,);
    operator!(BitXor bitxor BitXorAssign bitxor_assign xor: I32x4 i32, U32x4 u32, I16x8 i16, U8x16 u8, M32x4, M64x2, M16x8, M8x16,);
    macro_rules! shifts { ($($v:ident)+) => { $(
        impl core::ops::Shl<u32> for $v { type Output = $v; #[inline(always)] fn shl(self, k: u32) -> $v { $v::shl(self, k) } }
        impl core::ops::Shr<u32> for $v { type Output = $v; #[inline(always)] fn shr(self, k: u32) -> $v { $v::shr(self, k) } }
        impl core::ops::ShlAssign<u32> for $v { #[inline(always)] fn shl_assign(&mut self, k: u32) { *self = $v::shl(*self, k); } }
        impl core::ops::ShrAssign<u32> for $v { #[inline(always)] fn shr_assign(&mut self, k: u32) { *self = $v::shr(*self, k); } }
    )+ } }
    shifts!(I32x4 U32x4 I16x8);
    macro_rules! prefix { ($Op:ident $op:ident $of:ident: $($v:ident)+) => { $(
        impl core::ops::$Op for $v { type Output = $v; #[inline(always)] fn $op(self) -> $v { $v::$of(self) } }
    )+ } }
    prefix!(Neg neg neg: F32x4 F64x2);
    prefix!(Not not not: I32x4 U32x4 I16x8 U8x16 M32x4 M64x2 M16x8 M8x16);

    // Between vectors of other types, lane by lane what `as` does: toward zero, the nearest number if it does not fit,
    // and 0 for a NaN.
    impl F64x2 {
        // Lanes 2 and 3 of the result are 0.
        #[inline(always)] pub fn to_i32(self) -> I32x4 {
            // cvttpd2dq gives i32::MIN for all it cannot convert, which is right for what is too small.
            I32x4(pick!(wasm: i32x4_trunc_sat_f64x2_zero(self.0),
                sse: _mm_cvttpd_epi32(_mm_min_pd(_mm_and_pd(self.0, _mm_cmpeq_pd(self.0, self.0)), _mm_set1_pd(2147483647.0))),
                neon: vcombine_s32(vqmovn_s64(vcvtq_s64_f64(self.0)), vdup_n_s32(0)),
                any: [self.0[0] as i32, self.0[1] as i32, 0, 0]))
        }
    }
    impl I32x4 {
        #[inline(always)] pub fn to_f64_lo(self) -> F64x2 { F64x2(pick!(wasm: f64x2_convert_low_i32x4(self.0), sse: _mm_cvtepi32_pd(self.0), neon: vcvtq_f64_s64(vmovl_s32(vget_low_s32(self.0))), any: [self.0[0] as f64, self.0[1] as f64])) }
        #[inline(always)] pub fn to_f64_hi(self) -> F64x2 { self.swizzle::<2, 3, 2, 3>().to_f64_lo() }
    }
    impl U32x4 {
        #[inline(always)] pub fn to_f32(self) -> F32x4 {
            // Both halves fit in an f32, so only the sum is rounded.
            pick!(wasm: F32x4(f32x4_convert_u32x4(self.0)),
                sse: { let part = |x: U32x4| x.to_i32().to_f32(); part(self.shr(16)).mul(F32x4::splat(65536.0)).add(part(self.and(Self::splat(0xffff)))) },
                neon: F32x4(vcvtq_f32_u32(self.0)),
                any: F32x4(map(self.0, |a| a as f32)))
        }
    }
    impl F32x4 {
        #[inline(always)] pub fn to_u32(self) -> U32x4 {
            pick!(wasm: U32x4(u32x4_trunc_sat_f32x4(self.0)),
                sse: {
                    // From 2^31 on `low` is 0x80000000, and `high` has the other bits. From 2^32 on all bits are set.
                    let x = self.max(Self::splat(0.0));
                    let (low, high) = (I32x4(_mm_cvttps_epi32(x.0)), I32x4(_mm_cvttps_epi32(x.sub(Self::splat(2147483648.0)).0)));
                    U32x4(_mm_or_si128(low.or(high.and(low.shr(31))).0, x.ge(Self::splat(4294967296.0)).0))
                },
                neon: U32x4(vcvtq_u32_f32(self.0)),
                any: U32x4(map(self.0, |a| a as u32)))
        }
    }

    // `v.pack(m)`: the lanes where the mask is set move to the front in their order, and the others are 0.
    // For each of the 16 masks: the bytes that end up in each place, 0x80 for none.
    static PACK_BYTES: [[u8; 16]; 16] = {
        let mut t = [[0x80; 16]; 16];
        let mut k: usize = 0;
        while k < 256 {
            let (m, lane, byte) = (k / 16, k / 4 % 4, k % 4);
            if m >> lane & 1 == 1 { t[m][4 * (m & ((1 << lane) - 1)).count_ones() as usize + byte] = (4 * lane + byte) as u8; }
            k += 1;
        }
        t
    };
    // SSE2 has no such instruction: there the lanes that move by one or three places move by one, then by two.
    static PACK_STEPS: [[[u32; 4]; 2]; 16] = {
        let mut t = [[[0; 4]; 2]; 16];
        let mut k: usize = 0;
        while k < 64 {
            let (m, lane) = (k / 4, k % 4);
            let by = lane - (m & ((1 << lane) - 1)).count_ones() as usize;
            if m >> lane & 1 == 1 && by & 1 == 1 { t[m][0][lane] = !0; }
            if m >> lane & 1 == 1 && by & 2 == 2 { t[m][1][lane - (by & 1)] = !0; }
            k += 1;
        }
        t
    };
    impl U32x4 {
        #[inline(always)] pub fn pack(self, m: M32x4) -> Self {
            pick!(wasm: Self(i8x16_swizzle(self.0, core::mem::transmute(PACK_BYTES[m.bitmask() as usize & 15]))),
                sse41: Self(_mm_shuffle_epi8(self.0, core::mem::transmute(PACK_BYTES[m.bitmask() as usize & 15]))),
                sse: {
                    let [one, two] = PACK_STEPS[m.bitmask() as usize & 15];
                    let x = m.select(self, Self::splat(0));
                    let down = x.and(Self::of(one));
                    let x = x.xor(down).or(Self(_mm_srli_si128::<4>(down.0)));
                    let down = x.and(Self::of(two));
                    x.xor(down).or(Self(_mm_srli_si128::<8>(down.0)))
                },
                neon: Self(vreinterpretq_u32_u8(vqtbl1q_u8(vreinterpretq_u8_u32(self.0), core::mem::transmute(PACK_BYTES[m.bitmask() as usize & 15])))),
                any: { let (mut a, mut n) = ([0; 4], 0); for i in 0..4 { if m.0[i] != 0 { a[n] = self.0[i]; n += 1; } } Self(a) })
        }
    }
    impl I32x4 { #[inline(always)] pub fn pack(self, m: M32x4) -> Self { self.to_u32().pack(m).to_i32() } }
    impl F32x4 { #[inline(always)] pub fn pack(self, m: M32x4) -> Self { Self::from_bits(self.raw().to_u32().pack(m)) } }

    // The bits of the lanes as they are, for the functions after this module. CPUs do not agree on those of a NaN.
    impl F32x4 {
        #[inline(always)] pub(super) fn raw(self) -> I32x4 { I32x4(pick!(wasm: self.0, sse: _mm_castps_si128(self.0), neon: vreinterpretq_s32_f32(self.0), any: map(self.0, |a| a.to_bits() as i32))) }
    }
    impl F64x2 {
        #[inline(always)] pub(super) fn bit_add(self, c: u64) -> Self { Self(pick!(wasm: i64x2_add(self.0, u64x2_splat(c)), sse: _mm_castsi128_pd(_mm_add_epi64(_mm_castpd_si128(self.0), _mm_set1_epi64x(c as i64))), neon: vreinterpretq_f64_u64(vaddq_u64(vreinterpretq_u64_f64(self.0), vdupq_n_u64(c))), any: map(self.0, |a| f64::from_bits(a.to_bits().wrapping_add(c))))) }
        #[inline(always)] pub(super) fn bit_and(self, c: u64) -> Self { Self(pick!(wasm: v128_and(self.0, u64x2_splat(c)), sse: _mm_and_pd(self.0, _mm_castsi128_pd(_mm_set1_epi64x(c as i64))), neon: vreinterpretq_f64_u64(vandq_u64(vreinterpretq_u64_f64(self.0), vdupq_n_u64(c))), any: map(self.0, |a| f64::from_bits(a.to_bits() & c)))) }
        #[inline(always)] pub(super) fn bit_xor(self, o: Self) -> Self { Self(pick!(wasm: v128_xor(self.0, o.0), sse: _mm_xor_pd(self.0, o.0), neon: vreinterpretq_f64_u64(veorq_u64(vreinterpretq_u64_f64(self.0), vreinterpretq_u64_f64(o.0))), any: zip(self.0, o.0, |a, b| f64::from_bits(a.to_bits() ^ b.to_bits())))) }
        #[inline(always)] pub(super) fn bit_shl(self, k: u32) -> Self { Self(pick!(wasm: i64x2_shl(self.0, k), sse: _mm_castsi128_pd(_mm_sll_epi64(_mm_castpd_si128(self.0), _mm_cvtsi32_si128(k as i32))), neon: vreinterpretq_f64_u64(vshlq_u64(vreinterpretq_u64_f64(self.0), vdupq_n_s64(k as i64))), any: map(self.0, |a| f64::from_bits(a.to_bits() << k)))) }
        #[inline(always)] pub(super) fn bit_shr(self, k: u32) -> Self { Self(pick!(wasm: u64x2_shr(self.0, k), sse: _mm_castsi128_pd(_mm_srl_epi64(_mm_castpd_si128(self.0), _mm_cvtsi32_si128(k as i32))), neon: vreinterpretq_f64_u64(vshlq_u64(vreinterpretq_u64_f64(self.0), vdupq_n_s64(-(k as i64)))), any: map(self.0, |a| f64::from_bits(a.to_bits() >> k)))) }
        // The low 32 bits of four lanes.
        #[inline(always)] pub(super) fn low_words(lo: Self, hi: Self) -> I32x4 {
            I32x4(pick!(wasm: i32x4_shuffle::<0, 2, 4, 6>(lo.0, hi.0),
                sse: _mm_castps_si128(_mm_shuffle_ps::<0b10_00_10_00>(_mm_castpd_ps(lo.0), _mm_castpd_ps(hi.0))),
                neon: vuzp1q_s32(vreinterpretq_s32_f64(lo.0), vreinterpretq_s32_f64(hi.0)),
                any: [lo.0[0], lo.0[1], hi.0[0], hi.0[1]].map(|a| a.to_bits() as i32)))
        }
    }
}
pub type F32x4 = __smp_simd::F32x4;
pub type F64x2 = __smp_simd::F64x2;
pub type I32x4 = __smp_simd::I32x4;
pub type U32x4 = __smp_simd::U32x4;
pub type I16x8 = __smp_simd::I16x8;
pub type U8x16 = __smp_simd::U8x16;
pub type M32x4 = __smp_simd::M32x4;
pub type M64x2 = __smp_simd::M64x2;
pub type M16x8 = __smp_simd::M16x8;
pub type M8x16 = __smp_simd::M8x16;
// === @smp-simd-end ===

// `V::gather(xs, at)` has `xs[at.lane(i)]` in lane i, with one test for all lanes.
pub trait SmpPlaces: Copy { fn places(self) -> [i64; 4]; fn inside(self, len: usize) -> bool; }
impl SmpPlaces for U32x4 {
    #[inline(always)] fn places(self) -> [i64; 4] { [self.lane(0) as i64, self.lane(1) as i64, self.lane(2) as i64, self.lane(3) as i64] }
    #[inline(always)] fn inside(self, len: usize) -> bool { len > u32::MAX as usize || self.lt(Self::splat(len as u32)).all() }
}
// A negative lane is 2^31 or more as a `u32`, and stays out of bounds however long the slice is.
impl SmpPlaces for I32x4 {
    #[inline(always)] fn places(self) -> [i64; 4] { [self.lane(0) as i64, self.lane(1) as i64, self.lane(2) as i64, self.lane(3) as i64] }
    #[inline(always)] fn inside(self, len: usize) -> bool { self.to_u32().lt(U32x4::splat(len.min(1 << 31) as u32)).all() }
}
#[cold] #[inline(never)]
fn __smp_no_such_place(at: [i64; 4], len: usize) -> ! {
    let i = at.into_iter().find(|i| *i < 0 || *i as u64 >= len as u64).unwrap_or(0);
    panic!("index out of bounds: the len is {len} but the index is {i}")
}
#[inline(always)]
fn __smp_gather<T: Copy, I: SmpPlaces>(xs: &[T], at: I) -> [T; 4] {
    let places = at.places();
    if !at.inside(xs.len()) { __smp_no_such_place(places, xs.len()) }
    places.map(|i| unsafe { *xs.as_ptr().add(i as usize) })
}
impl F32x4 { #[inline(always)] pub fn gather<I: SmpPlaces>(xs: &[f32], at: I) -> Self { let [a, b, c, d] = __smp_gather(xs, at); Self::new(a, b, c, d) } }
impl I32x4 { #[inline(always)] pub fn gather<I: SmpPlaces>(xs: &[i32], at: I) -> Self { let [a, b, c, d] = __smp_gather(xs, at); Self::new(a, b, c, d) } }
impl U32x4 { #[inline(always)] pub fn gather<I: SmpPlaces>(xs: &[u32], at: I) -> Self { let [a, b, c, d] = __smp_gather(xs, at); Self::new(a, b, c, d) } }
// The same as `flush` of a scalar.
impl F32x4 { #[inline(always)] pub fn flush(self) -> Self { self.abs().lt(Self::splat(1e-30)).select(Self::splat(0.0), self) } }
impl F64x2 { #[inline(always)] pub fn flush(self) -> Self { self.abs().lt(Self::splat(1e-30)).select(Self::splat(0.0), self) } }

// === @smp-math-begin ===
// sin, cos, exp, ln and their like on F32x4 and F64x2. They are made of + - * / sqrt, comparisons and bits only: no `fma`
// and nothing of the system's math library, so the same bits come out everywhere. SPEC.md has the error of each one and
// scripts/test-math.mjs measures it.
// The methods are the usual ones: a multiple of pi/2 or ln 2 taken off in parts (Cody and Waite, 1980), for a huge number
// with as many bits of 2/pi as it takes (Payne and Hanek, 1983), and one polynomial for what is left. The numbers in the
// polynomials are our own, fitted to the smallest relative error and rounded to the lane; no code or table is taken over.
#[derive(Clone, Copy, Debug, PartialEq)] pub struct SinCos<T> { pub sin: T, pub cos: T }
impl<T: SmpInspect> SmpInspect for SinCos<T> { fn smp_inspect(&self) -> String { format!("SinCos({}, {})", self.sin.smp_inspect(), self.cos.smp_inspect()) } }

// c0 + x * (c1 + x * (c2 + ..)).
macro_rules! __smp_poly {
    ($v:ident $x:expr, $c:literal) => { $v::splat($c) };
    ($v:ident $x:expr, $c:literal $($more:literal)+) => { __smp_poly!($v $x, $($more)+).mul($x).add($v::splat($c)) };
}
// Adding 1.5 * 2^52 (or 1.5 * 2^23) to a number rounds it to a whole one, which then stands in the low bits of the sum.
#[inline(always)] fn __smp_whole_f64(x: F64x2) -> F64x2 { x.add(F64x2::splat(6755399441055744.0)) }
#[inline(always)] fn __smp_unwhole_f64(t: F64x2) -> F64x2 { t.sub(F64x2::splat(6755399441055744.0)) }
#[inline(always)] fn __smp_whole_f32(x: F32x4) -> F32x4 { x.add(F32x4::splat(12582912.0)) }
#[inline(always)] fn __smp_unwhole_f32(t: F32x4) -> F32x4 { t.sub(F32x4::splat(12582912.0)) }
// 2^n for the n in the low bits of `t`.
#[inline(always)] fn __smp_pow2_f64(t: F64x2) -> F64x2 { t.bit_add(1023).bit_shl(52) }
// p * 2^n in two steps, because 2^n alone can be too large or too small for a lane. Only the last step rounds.
#[inline(always)] fn __smp_scale_f64(p: F64x2, n: F64x2) -> F64x2 {
    let half = __smp_whole_f64(n.mul(F64x2::splat(0.5)));
    p.mul(__smp_pow2_f64(half)).mul(__smp_pow2_f64(__smp_whole_f64(n.sub(__smp_unwhole_f64(half)))))
}
#[inline(always)] fn __smp_scale_f32(p: F32x4, t: F32x4) -> F32x4 {
    #[inline(always)] fn pow2(n: I32x4) -> F32x4 { F32x4::from_bits(n.add(I32x4::splat(127)).shl(23).to_u32()) }
    let n = t.raw().sub(I32x4::splat(0x4b400000));
    let half = n.shr(1);
    p.mul(pow2(half)).mul(pow2(n.sub(half)))
}
// Changes the sign of the lanes where the sign bit of `by` is set.
#[inline(always)] fn __smp_flip_f32(x: F32x4, by: I32x4) -> F32x4 { F32x4::from_bits(x.raw().xor(by.and(I32x4::splat(i32::MIN))).to_u32()) }
#[inline(always)] fn __smp_flip_f64(x: F64x2, by: F64x2) -> F64x2 { x.bit_xor(by.bit_and(1 << 63)) }

// The functions named `quarter` give q and r with x = q * pi/2 + r and r from -pi/4 to pi/4, for x from 0 up. Only the two
// lowest bits of q count. This one is for a single large x, which is m * 2^e: the bits of 2/pi that make multiples of 4
// are left out, and of the next 192 enough remain also where x is as close to a multiple of pi/2 as an f64 can be.
// Gives r as the sum of two numbers.
#[cold] #[inline(never)]
fn __smp_quarter_far(x: f64) -> (f64, f64, i32) {
    // 2/pi after the point, with 64 zeros in front.
    static TWO_BY_PI: [u64; 20] = [
        0, 0xa2f9836e4e441529, 0xfc2757d1f534ddc0, 0xdb6295993c439041, 0xfe5163abdebbc561, 0xb7246e3a424dd2e0, 0x06492eea09d1921c,
        0xfe1deb1cb129a73e, 0xe88235f52ebb4484, 0xe99c7026b45f7e41, 0x3991d639835339f4, 0x9c845f8bbdf9283b, 0x1ff897ffde05980f,
        0xef2f118b5a0a6d1f, 0x6d367ecf27cb09b7, 0x4f463f669e5fea2d, 0x7527bac7ebe5f17b, 0x3d0739f78a5292ea, 0x6bfb5fb11f8d5d08,
        0x56033046fc7b6bab,
    ];
    if !x.is_finite() { return (f64::NAN, f64::NAN, 0); }
    let bits = x.to_bits();
    let from = (bits >> 52) as usize - 1013;
    let word = |k: usize| {
        let two = (TWO_BY_PI[from / 64 + k] as u128) << 64 | TWO_BY_PI[from / 64 + k + 1] as u128;
        (two >> (64 - from % 64)) as u64 as u128
    };
    let m = (bits & (!0 >> 12) | 1 << 52) as u128;
    let mid = m * word(1) + (m * word(2) >> 64);
    let turns = (m * word(0) + (mid >> 64)) << 64 | mid as u64 as u128;
    // q stands in the two highest bits, rounded to the nearest.
    let q = turns.wrapping_add(1 << 125) >> 126;
    let rest = turns.wrapping_sub(q << 126) as i128;
    let zeros = rest.unsigned_abs().leading_zeros();
    let r = (rest.unsigned_abs() << zeros >> 64) * 0xc90fdaa22168c235;
    let one = f64::from_bits(((898 - zeros) as u64) << 52);
    let one = if rest < 0 { -one } else { one };
    let hi = r as f64;
    (hi * one, r.wrapping_sub(hi as u128) as i128 as f64 * one, q as i32)
}
#[inline(always)]
fn __smp_quarter_f32(x: F32x4) -> (F32x4, I32x4) {
    #[inline(always)] fn half(x: F64x2) -> (F64x2, F64x2) {
        let t = __smp_whole_f64(x.mul(F64x2::splat(0.6366197723675814)));
        let n = __smp_unwhole_f64(t);
        (x.sub(n.mul(F64x2::splat(1.5707963109016418))).sub(n.mul(F64x2::splat(1.5893254773528196e-08))), t)
    }
    let ((a, t), (b, u)) = (half(x.widen_lo()), half(x.widen_hi()));
    let near = (F32x4::narrow(a, b), F64x2::low_words(t, u));
    if x.ge(F32x4::splat(134217728.0)).any() { __smp_quarter_far_f32(x, near) } else { near }
}
// Leaves the other lanes alone: what a lane gives must not depend on its neighbours.
#[cold] #[inline(never)]
fn __smp_quarter_far_f32(x: F32x4, near: (F32x4, I32x4)) -> (F32x4, I32x4) {
    let (mut r, mut q) = near;
    for i in 0..4 {
        if x.lane(i) >= 134217728.0 {
            let (hi, lo, k) = __smp_quarter_far(x.lane(i) as f64);
            r = r.with_lane(i, (hi + lo) as f32);
            q = q.with_lane(i, k);
        }
    }
    (r, q)
}
// Here pi/2 has four parts of 33 bits, and what the subtractions lose is kept: r is the sum of the first two results.
#[inline(always)]
fn __smp_quarter_f64(x: F64x2) -> (F64x2, F64x2, F64x2) {
    #[inline(always)] fn minus(a: F64x2, b: F64x2) -> (F64x2, F64x2) {
        let s = a.sub(b);
        let v = s.sub(a);
        (s, a.sub(s.sub(v)).sub(b.add(v)))
    }
    let t = __smp_whole_f64(x.mul(F64x2::splat(0.6366197723675814)));
    let n = __smp_unwhole_f64(t);
    let (a, lost) = minus(x.sub(n.mul(F64x2::splat(1.5707963267341256))), n.mul(F64x2::splat(6.077100506303966e-11)));
    let (a, more) = minus(a, n.mul(F64x2::splat(2.0222662487111665e-21)));
    let lost = lost.add(more).sub(n.mul(F64x2::splat(8.4784276603689e-32)));
    let r = a.add(lost);
    let near = (r, a.sub(r).add(lost), t);
    if x.ge(F64x2::splat(1048576.0)).any() { __smp_quarter_far_f64(x, near) } else { near }
}
#[cold] #[inline(never)]
fn __smp_quarter_far_f64(x: F64x2, near: (F64x2, F64x2, F64x2)) -> (F64x2, F64x2, F64x2) {
    let (mut r, mut rest, mut t) = near;
    for i in 0..2 {
        if x.lane(i) >= 1048576.0 {
            let (hi, lo, k) = __smp_quarter_far(x.lane(i));
            r = r.with_lane(i, hi);
            rest = rest.with_lane(i, lo);
            t = t.with_lane(i, 6755399441055744.0 + k as f64);
        }
    }
    (r, rest, t)
}

impl F32x4 {
    #[inline(always)]
    pub fn sin_cos(self) -> SinCos<Self> {
        let (r, q) = __smp_quarter_f32(self.abs());
        let z = r.mul(r);
        let s = r.add(r.mul(z).mul(__smp_poly!(F32x4 z, -0.16666655242443085 0.008332189172506332 -0.00019518287444952875)));
        let c = F32x4::splat(1.0).sub(z.mul(F32x4::splat(0.5)));
        let c = c.add(z.mul(z).mul(__smp_poly!(F32x4 z, 0.04166664555668831 -0.0013887310633435845 2.4432567443000153e-05)));
        let odd = q.and(I32x4::splat(1)).eq(I32x4::splat(1));
        SinCos {
            sin: __smp_flip_f32(odd.select(c, s), q.shl(30).xor(self.raw())),
            cos: __smp_flip_f32(odd.select(s, c), q.add(I32x4::splat(1)).shl(30)),
        }
    }
    #[inline(always)] pub fn sin(self) -> Self { self.sin_cos().sin }
    #[inline(always)] pub fn cos(self) -> Self { self.sin_cos().cos }
    #[inline(always)] pub fn tan(self) -> Self { let t = self.sin_cos(); t.sin.div(t.cos) }
}
impl F64x2 {
    #[inline(always)]
    pub fn sin_cos(self) -> SinCos<Self> {
        let (r, rest, q) = __smp_quarter_f64(self.abs());
        let z = r.mul(r);
        let half = z.mul(F64x2::splat(0.5));
        let w = F64x2::splat(1.0).sub(half);
        let s = z.mul(r).mul(__smp_poly!(F64x2 z, -0.1666666666666663 0.008333333333321907 -0.00019841269829446256
            2.7557313577911295e-06 -2.5050741667077327e-08 1.5895908323741744e-10));
        let s = r.add(s.add(rest.mul(w)));
        let c = z.mul(z).mul(__smp_poly!(F64x2 z, 0.041666666666666595 -0.0013888888888873342 2.4801587289001795e-05
            -2.7557314216856394e-07 2.087570535770133e-09 -1.1358746598096063e-11));
        let c = w.add(F64x2::splat(1.0).sub(w).sub(half).add(c.sub(r.mul(rest))));
        // 2.0 where q is odd.
        let odd = q.bit_and(1).bit_shl(62).ne(F64x2::splat(0.0));
        SinCos {
            sin: __smp_flip_f64(odd.select(c, s), q.bit_shl(62).bit_xor(self)),
            cos: __smp_flip_f64(odd.select(s, c), q.bit_add(1).bit_shl(62)),
        }
    }
    #[inline(always)] pub fn sin(self) -> Self { self.sin_cos().sin }
    #[inline(always)] pub fn cos(self) -> Self { self.sin_cos().cos }
    #[inline(always)] pub fn tan(self) -> Self { let t = self.sin_cos(); t.sin.div(t.cos) }
}

// Outside of what `clamp` leaves, the result is 0 or infinite. `clamp` lets a NaN through.
impl F32x4 {
    #[inline(always)]
    pub fn exp(self) -> Self {
        let x = self.clamp(F32x4::splat(-104.0), F32x4::splat(89.0));
        let t = __smp_whole_f32(x.mul(F32x4::splat(1.442695)));
        let n = __smp_unwhole_f32(t);
        let r = x.sub(n.mul(F32x4::splat(0.693359375))).sub(n.mul(F32x4::splat(-0.00021219444)));
        let e = __smp_poly!(F32x4 r, 0.4999999403953552 0.1666652113199234 0.04166826978325844 0.00836868491023779 0.001382041722536087);
        __smp_scale_f32(F32x4::splat(1.0).add(r.add(r.mul(r).mul(e))), t)
    }
}
impl F32x4 {
    #[inline(always)]
    pub fn exp2(self) -> Self {
        let x = self.clamp(F32x4::splat(-151.0), F32x4::splat(129.0));
        let t = __smp_whole_f32(x);
        let r = x.sub(__smp_unwhole_f32(t));
        let e = __smp_poly!(F32x4 r, 0.6931471824645996 0.24022647738456726 0.05550359562039375 0.00961849931627512
            0.0013390971580520272 0.00015329332381952554);
        __smp_scale_f32(F32x4::splat(1.0).add(r.mul(e)), t)
    }
}
impl F64x2 {
    #[inline(always)]
    pub fn exp(self) -> Self {
        let x = self.clamp(F64x2::splat(-746.0), F64x2::splat(710.0));
        let n = __smp_unwhole_f64(__smp_whole_f64(x.mul(F64x2::splat(1.4426950408889634))));
        let hi = x.sub(n.mul(F64x2::splat(0.6931471805598903)));
        let lo = n.mul(F64x2::splat(5.497923018708371e-14));
        let r = hi.sub(lo);
        let e = __smp_poly!(F64x2 r, 0.5000000000000011 0.16666666666666452 0.041666666666527324 0.00833333333347197
            0.0013888888944213699 0.0001984126955129105 2.4801492597104046e-05 2.7557548967989857e-06 2.763040251389457e-07
            2.50113011843668e-08);
        __smp_scale_f64(F64x2::splat(1.0).add(hi.sub(lo.sub(r.mul(r).mul(e)))), n)
    }
}
impl F64x2 {
    #[inline(always)]
    pub fn exp2(self) -> Self {
        let x = self.clamp(F64x2::splat(-1076.0), F64x2::splat(1025.0));
        let n = __smp_unwhole_f64(__smp_whole_f64(x));
        let r = x.sub(n);
        let e = __smp_poly!(F64x2 r, 0.6931471805599453 0.24022650695910108 0.055504108664821715 0.009618129107601597
            0.001333355814654839 0.00015403530449048218 1.5252733631928706e-05 1.321543882963607e-06 1.0178160881324549e-07
            7.0732341002809015e-09 4.4387408585772476e-10);
        __smp_scale_f64(F64x2::splat(1.0).add(r.mul(e)), n)
    }
}

// x = m * 2^k with m from sqrt(1/2) to sqrt(2), as m - 1 and k. A subnormal number is made a normal one first.
#[inline(always)]
fn __smp_split_f32(x: F32x4) -> (F32x4, F32x4) {
    let small = x.lt(F32x4::splat(f32::MIN_POSITIVE));
    let i = small.select(x.mul(F32x4::splat(33554432.0)), x).raw().sub(I32x4::splat(0x3f3504f3));
    let m = F32x4::from_bits(i.and(I32x4::splat(0x7fffff)).add(I32x4::splat(0x3f3504f3)).to_u32());
    (m.sub(F32x4::splat(1.0)), i.shr(23).to_f32().sub(small.select(F32x4::splat(25.0), F32x4::splat(0.0))))
}
#[inline(always)]
fn __smp_split_f64(x: F64x2) -> (F64x2, F64x2) {
    let small = x.lt(F64x2::splat(f64::MIN_POSITIVE));
    // The offset makes the exponent bits those of m * 2^k with this m, still with 1023 on top.
    let i = small.select(x.mul(F64x2::splat(18014398509481984.0)), x).bit_add(0x3ff0000000000000 - 0x3fe6a09e667f3bcd);
    let m = i.bit_and(!0 >> 12).bit_add(0x3fe6a09e667f3bcd);
    // As the low bits of 2^52 the exponent becomes a number.
    let k = i.bit_shr(52).bit_add(0x4330000000000000).sub(F64x2::splat(4503599627370496.0 + 1023.0));
    (m.sub(F64x2::splat(1.0)), k.sub(small.select(F64x2::splat(54.0), F64x2::splat(0.0))))
}
// A logarithm is `y` for a positive finite x.
#[inline(always)]
fn __smp_log_ends_f32(x: F32x4, y: F32x4) -> F32x4 {
    let zero = F32x4::splat(0.0);
    let y = x.gt(zero).select(y, x.eq(zero).select(F32x4::splat(f32::NEG_INFINITY), F32x4::splat(f32::NAN)));
    x.eq(F32x4::splat(f32::INFINITY)).select(x, y)
}
#[inline(always)]
fn __smp_log_ends_f64(x: F64x2, y: F64x2) -> F64x2 {
    let zero = F64x2::splat(0.0);
    let y = x.gt(zero).select(y, x.eq(zero).select(F64x2::splat(f64::NEG_INFINITY), F64x2::splat(f64::NAN)));
    x.eq(F64x2::splat(f64::INFINITY)).select(x, y)
}
impl F32x4 {
    #[inline(always)]
    pub fn ln(self) -> Self {
        let (f, k) = __smp_split_f32(self);
        let z = f.mul(f);
        let l = __smp_poly!(F32x4 f, 0.3333331346511841 -0.25000008940696716 0.2000207155942917 -0.16667991876602173 0.14220364391803741
            -0.12406168133020401 0.11883413046598434 -0.11670447885990143 0.06750023365020752);
        let y = f.mul(z).mul(l).add(k.mul(F32x4::splat(-0.00021219444))).sub(z.mul(F32x4::splat(0.5)));
        __smp_log_ends_f32(self, k.mul(F32x4::splat(0.693359375)).add(f.add(y)))
    }
}
impl F32x4 {
    #[inline(always)]
    pub fn log2(self) -> Self {
        let (f, k) = __smp_split_f32(self);
        let l = __smp_poly!(F32x4 f, 0.4426950514316559 -0.7213475108146667 0.4808967113494873 -0.36068394780158997 0.2886117994785309
            -0.23990830779075623 0.2042110711336136 -0.18865002691745758 0.18686723709106445 -0.11559858918190002);
        __smp_log_ends_f32(self, k.add(f.add(f.mul(l))))
    }
}
// ln(1 + f) = f - half + rest, with half = f * f / 2: half and rest.
#[inline(always)]
fn __smp_ln1p_f64(f: F64x2) -> (F64x2, F64x2) {
    let s = f.div(F64x2::splat(2.0).add(f));
    let z = s.mul(s);
    let half = f.mul(f).mul(F64x2::splat(0.5));
    let l = __smp_poly!(F64x2 z, 0.6666666666666734 0.3999999999941708 0.28571428741880545 0.22222198623216052 0.18183561809048765
        0.1531411315029629 0.1479533916030594);
    (half, s.mul(half.add(z.mul(l))))
}
impl F64x2 {
    #[inline(always)]
    pub fn ln(self) -> Self {
        let (f, k) = __smp_split_f64(self);
        let (half, rest) = __smp_ln1p_f64(f);
        let y = f.sub(half.sub(rest.add(k.mul(F64x2::splat(5.497923018708371e-14)))));
        __smp_log_ends_f64(self, k.mul(F64x2::splat(0.6931471805598903)).add(y))
    }
}
impl F64x2 {
    #[inline(always)]
    pub fn log2(self) -> Self {
        let (f, k) = __smp_split_f64(self);
        let (half, rest) = __smp_ln1p_f64(f);
        // ln(1 + f) = hi + lo, where hi has so few bits that its product with 1/ln 2 (in two parts too) is exact.
        let a = f.sub(half);
        let c = a.mul(F64x2::splat(134217729.0));
        let hi = c.sub(c.sub(a));
        let lo = f.sub(hi).sub(half).add(rest);
        let top = hi.mul(F64x2::splat(1.4426946640014648));
        let low = lo.add(hi).mul(F64x2::splat(3.768874985636099e-07)).add(lo.mul(F64x2::splat(1.4426946640014648)));
        let y = k.add(top);
        __smp_log_ends_f64(self, y.add(low.add(k.sub(y).add(top))))
    }
}

impl F32x4 {
    // 2^(y * log2 x) in f64: an error in log2 x grows with y, and f64 has the bits to spare.
    #[inline(always)]
    pub fn pow(self, y: Self) -> Self {
        #[inline(always)] fn half(x: F64x2, y: F64x2) -> F64x2 {
            let i = x.bit_add(0x3ff0000000000000 - 0x3fe6a09e667f3bcd);
            let k = i.bit_shr(52).bit_add(0x4330000000000000).sub(F64x2::splat(4503599627370496.0 + 1023.0));
            let (m, one) = (i.bit_and(!0 >> 12).bit_add(0x3fe6a09e667f3bcd), F64x2::splat(1.0));
            let s = m.sub(one).div(m.add(one));
            let z = s.mul(s);
            let l = k.add(s.mul(__smp_poly!(F64x2 z, 2.88539008177785 0.9617966941133261 0.5770779423763851 0.41220925087908356
                0.31990576697377243 0.2828990715515775)));
            let l = x.lt(F64x2::splat(f64::INFINITY)).select(l, x);
            let l = x.eq(F64x2::splat(0.0)).select(F64x2::splat(f64::NEG_INFINITY), l);
            let v = y.mul(l).clamp(F64x2::splat(-200.0), F64x2::splat(200.0));
            let t = __smp_whole_f64(v);
            let r = v.sub(__smp_unwhole_f64(t));
            one.add(r.mul(__smp_poly!(F64x2 r, 0.6931471807046289 0.24022651066669937 0.05550410365505931 0.009618038119794206
                0.0013333935493066741 0.00015466759550659964 1.519605087642474e-05))).mul(__smp_pow2_f64(t))
        }
        let (x, zero, one, inf) = (self.abs(), F32x4::splat(0.0), F32x4::splat(1.0), F32x4::splat(f32::INFINITY));
        let p = F32x4::narrow(half(x.widen_lo(), y.widen_lo()), half(x.widen_hi(), y.widen_hi()));
        let (whole, y2) = (y.trunc().eq(y), y.mul(F32x4::splat(0.5)));
        let odd = whole.and(y2.trunc().ne(y2));
        let p = odd.select(__smp_flip_f32(p, self.raw()), p);
        let p = self.lt(zero).and(self.ne(inf.neg())).and(whole.not()).select(F32x4::splat(f32::NAN), p);
        let always_one = y.eq(zero).or(self.eq(one)).or(self.eq(one.neg()).and(y.abs().eq(inf)));
        always_one.select(one, p)
    }
}
impl F32x4 {
    // The angle of the point (x, self), from -pi to pi. pi and pi/2 have a second part that an f32 has no room for.
    #[inline(always)]
    pub fn atan2(self, x: Self) -> Self {
        let zero = F32x4::splat(0.0);
        let (ax, ay) = (x.abs(), self.abs());
        let (least, most) = (ax.min(ay), ax.max(ay));
        // Also right where both are 0 or both are infinite.
        let a = most.eq(zero).select(zero, least.eq(most).select(F32x4::splat(1.0), least.div(most)));
        let z = a.mul(a);
        let t = a.add(a.mul(z).mul(__smp_poly!(F32x4 z, -0.33333298563957214 0.1999853253364563 -0.14264078438282013 0.10951347649097443
            -0.0840103030204773 0.05791645869612694 -0.03113703243434429 0.010892747901380062 -0.0017887415597215295)));
        let (steep, left) = (ay.gt(ax), x.raw().lt(I32x4::splat(0)));
        let t = steep.xor(left).select(t.neg(), t);
        let hi = steep.select(F32x4::splat(1.5707964), left.select(F32x4::splat(3.1415927), zero));
        let lo = steep.select(F32x4::splat(-4.371139e-08), left.select(F32x4::splat(-8.742278e-08), zero));
        let angle = __smp_flip_f32(hi.add(t.add(lo)), self.raw());
        x.eq(x).and(self.eq(self)).select(angle, F32x4::splat(f32::NAN))
    }
}
// asin(x) for x from 0 to 1/2. Above that asin(x) = pi/2 - 2 * asin(sqrt((1 - x) / 2)): the mask, and the asin on the right.
#[inline(always)]
fn __smp_asin_f32(x: F32x4) -> (M32x4, F32x4) {
    let half = F32x4::splat(0.5);
    let big = x.gt(half);
    let z = big.select(F32x4::splat(1.0).sub(x).mul(half), x.mul(x));
    let s = big.select(z.sqrt(), x);
    (big, s.add(s.mul(z).mul(__smp_poly!(F32x4 z, 0.16666752099990845 0.0749531239271164 0.04546863213181496 0.024187663570046425 0.04215312376618385))))
}
impl F32x4 {
    #[inline(always)]
    pub fn asin(self) -> Self {
        let (big, p) = __smp_asin_f32(self.abs());
        let y = F32x4::splat(1.5707964).sub(p.add(p).add(F32x4::splat(4.371139e-08)));
        __smp_flip_f32(big.select(y, p), self.raw())
    }
    #[inline(always)]
    pub fn acos(self) -> Self {
        let (big, p) = __smp_asin_f32(self.abs());
        let left = self.raw().lt(I32x4::splat(0));
        let ends = left.select(F32x4::splat(3.1415927).sub(p.add(p).add(F32x4::splat(8.742278e-08))), p.add(p));
        let y = F32x4::splat(1.5707964).sub(left.select(p.neg(), p).add(F32x4::splat(4.371139e-08)));
        big.select(ends, y)
    }
}
// === @smp-math-end ===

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
