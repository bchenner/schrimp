// End-to-end verification for built-in file embedding (`embed_bytes` / `embed_text`),
// compiler-bundled `std::` modules, and `std::png` (including independent PNG/CRC/zlib verification).
//
// usage: node scripts/test-embed-std.mjs

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import zlib from 'node:zlib';
import { runSmp } from './lib/smp-wasm.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const STD_DIR = path.join(ROOT, 'stdlib/std');
const exe = process.platform === 'win32' ? '.exe' : '';
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-embed-std-'));

function sha256Hex(buf) {
  return createHash('sha256').update(buf).digest('hex');
}

function findPythonWithZ3() {
  for (const py of ['python3', 'python']) {
    const r = spawnSync(py, ['-c', 'import z3'], { encoding: 'utf8' });
    if (r.status === 0) return py;
  }
  return null;
}

// Independent IEEE 802.3 CRC-32 for PNG chunk verification.
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = (c & 1) ? ((c >>> 1) ^ 0xedb88320) >>> 0 : (c >>> 1);
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = (CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8)) >>> 0;
  return (c ^ 0xffffffff) >>> 0;
}

// Independently parse a PNG file, check signature + every chunk CRC + IHDR + zlib inflate + pixels.
function decodeAndVerifyPng(buf) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  assert.ok(buf.length >= 33, `PNG too short (${buf.length} bytes)`);
  assert.ok(buf.subarray(0, 8).equals(sig), 'bad PNG signature');

  let off = 8;
  let ihdr = null;
  const idats = [];
  let sawIend = false;
  while (off < buf.length) {
    assert.ok(off + 12 <= buf.length, 'truncated PNG chunk header');
    const len = buf.readUInt32BE(off);
    const type = buf.subarray(off + 4, off + 8).toString('ascii');
    assert.ok(off + 12 + len <= buf.length, `truncated PNG chunk ${type}`);
    const body = buf.subarray(off + 8, off + 8 + len);
    const wantCrc = buf.readUInt32BE(off + 8 + len);
    const gotCrc = crc32(buf.subarray(off + 4, off + 8 + len));
    assert.equal(gotCrc, wantCrc, `CRC mismatch on chunk ${type}`);

    if (type === 'IHDR') {
      assert.equal(len, 13);
      ihdr = {
        width: body.readUInt32BE(0),
        height: body.readUInt32BE(4),
        bitDepth: body[8],
        colorType: body[9],
        compression: body[10],
        filter: body[11],
        interlace: body[12],
      };
    } else if (type === 'IDAT') {
      idats.push(body);
    } else if (type === 'IEND') {
      assert.equal(len, 0);
      sawIend = true;
    }
    off += 12 + len;
  }
  assert.ok(ihdr, 'missing IHDR chunk');
  assert.ok(sawIend, 'missing IEND chunk');
  assert.equal(ihdr.bitDepth, 8);
  assert.equal(ihdr.colorType, 2);
  assert.equal(ihdr.compression, 0);
  assert.equal(ihdr.filter, 0);
  assert.equal(ihdr.interlace, 0);

  const raw = zlib.inflateSync(Buffer.concat(idats));
  const rowStride = 1 + ihdr.width * 3;
  assert.equal(raw.length, ihdr.height * rowStride, 'unexpected inflated scanline length');
  const pixels = new Uint32Array(ihdr.width * ihdr.height);
  for (let y = 0; y < ihdr.height; y++) {
    const rowOff = y * rowStride;
    assert.equal(raw[rowOff], 0, `expected filter type 0 on row ${y}`);
    for (let x = 0; x < ihdr.width; x++) {
      const r = raw[rowOff + 1 + x * 3];
      const g = raw[rowOff + 1 + x * 3 + 1];
      const b = raw[rowOff + 1 + x * 3 + 2];
      pixels[y * ihdr.width + x] = ((r << 16) | (g << 8) | b) >>> 0;
    }
  }
  return { width: ihdr.width, height: ihdr.height, pixels };
}

function collectSmpFiles(dir) {
  const out = [];
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) out.push(...collectSmpFiles(full));
    else if (ent.name.endsWith('.smp')) out.push(full);
  }
  return out.sort();
}

const pyZ3 = findPythonWithZ3();
const results = [];

async function runCase(name, fn) {
  const t0 = performance.now();
  await fn();
  const ms = Math.round(performance.now() - t0);
  results.push({ name, ok: true, ms });
  console.log(`PASS ${name} (${ms} ms)`);
}

try {
  // 1. Run `smp test` on every compiler-bundled module under stdlib/std/
  await runCase('stdlib/std/*.smp self-tests', () => {
    const files = collectSmpFiles(STD_DIR);
    assert.ok(files.length >= 1, 'expected at least stdlib/std/png.smp');
    for (const f of files) {
      const r = runSmp(['test', f]);
      assert.equal(r.status, 0, `smp test ${f} failed:\n${r.stdout}\n${r.stderr}`);
    }
  });

  // 2. Build & run a program from outside the repo using `std::png`, verify with Node zlib + CRC-32
  await runCase('std::png independent decode (1x1, 3x2, 200x120 multi-block) from outside repo', () => {
    const dir = path.join(tmp, 'outside-png');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'Schrimp.toml'), 'edition = "2027-preview"\n\n[caps]\nallow = ["Fs"]\n');
    fs.writeFileSync(
      path.join(dir, 'make_pngs.smp'),
      `mod make_pngs;
use std::png::{png_from_rgb, png_size};

fn main(cap fs: Fs) void!str {
  let one = png_from_rgb([0x123456], 1);
  assert(png_size(one).unwrap().width == 1);
  fs.write_bytes("one.png", one)?;

  let small = png_from_rgb([0xff0000, 0x00ff00, 0x0000ff, 0xffff00, 0x00ffff, 0xff00ff], 3);
  let s2 = png_size(small).unwrap();
  assert(s2.width == 3 && s2.height == 2);
  fs.write_bytes("small.png", small)?;

  let w: usize = 200;
  let h: usize = 120;
  let mut big_px: Vec[u32] = vec_with_cap(w * h);
  for y in 0..h {
    for x in 0..w {
      let r = ((x * 255) / (w - 1)) as u32;
      let g = ((y * 255) / (h - 1)) as u32;
      let b = (((x + y) * 7) & 255) as u32;
      big_px.push((r << 16) | (g << 8) | b);
    }
  }
  let big = png_from_rgb(big_px, w);
  let s3 = png_size(big).unwrap();
  assert(s3.width == 200 && s3.height == 120);
  fs.write_bytes("big.png", big)?;
  ret ok();
}
`
    );
    const r = runSmp(['run', path.join(dir, 'make_pngs.smp')], { cwd: dir });
    assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);

    const d1 = decodeAndVerifyPng(fs.readFileSync(path.join(dir, 'one.png')));
    assert.equal(d1.width, 1);
    assert.equal(d1.height, 1);
    assert.deepEqual([...d1.pixels], [0x123456]);

    const d2 = decodeAndVerifyPng(fs.readFileSync(path.join(dir, 'small.png')));
    assert.equal(d2.width, 3);
    assert.equal(d2.height, 2);
    assert.deepEqual([...d2.pixels], [0xff0000, 0x00ff00, 0x0000ff, 0xffff00, 0x00ffff, 0xff00ff]);

    const d3 = decodeAndVerifyPng(fs.readFileSync(path.join(dir, 'big.png')));
    assert.equal(d3.width, 200);
    assert.equal(d3.height, 120);
    for (let y = 0; y < 120; y++) {
      for (let x = 0; x < 200; x++) {
        const rC = Math.floor((x * 255) / 199);
        const gC = Math.floor((y * 255) / 119);
        const bC = ((x + y) * 7) & 255;
        const want = ((rC << 16) | (gC << 8) | bC) >>> 0;
        assert.equal(d3.pixels[y * 200 + x], want, `pixel mismatch at (${x},${y})`);
      }
    }
  });

  // 3. Trap location inside `std/png.smp`, plus fmt / query graph / verify + bundle / wasm+JS / rust-module
  await runCase('std::png trap location, fmt, graph, verify bundle, wasm+JS, rust-module', async () => {
    const dir = path.join(tmp, 'std-tools');
    fs.mkdirSync(dir, { recursive: true });

    // Trap inside std/png.smp must cite `std/png.smp:<line>`
    const trapFile = path.join(dir, 'trap_std.smp');
    fs.writeFileSync(
      trapFile,
      `mod trap_std;
use std::png::{png_from_rgb};
fn main() {
  let empty: Vec[u32] = vec_new();
  let _ = png_from_rgb(empty, 0);
}
`
    );
    const bTrap = runSmp(['build', trapFile, '--target=native', '-o', dir]);
    assert.equal(bTrap.status, 0, `${bTrap.stdout}\n${bTrap.stderr}`);
    const runTrap = spawnSync(path.join(dir, `trap_std${exe}`), [], { encoding: 'utf8' });
    assert.notEqual(runTrap.status, 0, 'expected trap on width == 0');
    assert.match(runTrap.stderr, /std\/png\.smp:\d+/, `expected std/png.smp:<line> in stderr:\n${runTrap.stderr}`);

    // fmt, query graph, verify + bundle, wasm+JS, rust-module
    const appFile = path.join(dir, 'app_std.smp');
    fs.writeFileSync(
      appFile,
      `mod app_std;
use std::png::{png_from_rgb, png_size, PngSize};

@verify(bounds)
pub fn first_byte(px: []u32) u8 req px.len == 4 {
  let png = png_from_rgb(px, 2);
  if png.len > 0 { ret png[0]; }
  ret 0;
}

pub fn dims_packed(px: []u32, w: usize) u32 {
  let png = png_from_rgb(px, w);
  ret match png_size(png) {
    Some(s) => s.width * 1000 + s.height,
    None => 0,
  };
}
`
    );
    const fCompact = runSmp(['fmt', appFile, '--compact']);
    assert.equal(fCompact.status, 0, fCompact.stderr);
    assert.ok(fCompact.stdout.includes('use std::png::{png_from_rgb,png_size,PngSize};'));
    const fHuman = runSmp(['fmt', path.join(STD_DIR, 'png.smp'), '--human']);
    assert.equal(fHuman.status, 0, fHuman.stderr);

    const gRes = runSmp(['query', 'graph', appFile]);
    assert.equal(gRes.status, 0, `${gRes.stdout}\n${gRes.stderr}`);
    const graph = JSON.parse(gRes.stdout);
    const names = graph.items.map((it) => it.name);
    assert.ok(names.includes('png_from_rgb') && names.includes('png_size') && names.includes('PngSize'), `graph: ${names}`);

    const certDir = path.join(dir, 'cert');
    const vRes = runSmp(['verify', appFile, '--tv', `--emit-bundle=${certDir}`]);
    assert.equal(vRes.status, 0, `${vRes.stdout}\n${vRes.stderr}`);
    const certPath = path.join(certDir, 'app_std.smp.cert.json');
    assert.ok(fs.existsSync(certPath));
    if (pyZ3) {
      const audit = spawnSync(pyZ3, [path.join(ROOT, 'scripts/verify-cert.py'), certPath], { encoding: 'utf8' });
      assert.equal(audit.status, 0, `${audit.stdout}\n${audit.stderr}`);
    }

    const rMod = runSmp(['build', appFile, '--target=rust-module', '-o', dir]);
    assert.equal(rMod.status, 0, `${rMod.stdout}\n${rMod.stderr}`);
    const rsText = fs.readFileSync(path.join(dir, 'app_std.rs'), 'utf8');
    const firstLine = rsText.split('\n')[0];
    assert.ok(firstLine.includes('std/png.smp'), `rust-module header missing std/png.smp: ${firstLine}`);
    assert.ok(!rsText.includes(dir), 'rust-module should not contain PC temp path');

    const wasmDir = path.join(dir, 'wasm');
    const wRes = runSmp(['build', appFile, '--target=wasm', '--release', '-o', wasmDir]);
    assert.equal(wRes.status, 0, `${wRes.stdout}\n${wRes.stderr}`);
    const { loadSchrimpWasm } = await import(pathToFileURL(path.join(wasmDir, 'app_std.mjs')));
    const m = await loadSchrimpWasm();
    const ptr = m.alloc(16);
    new Uint32Array(m.memory.buffer, ptr, 4).set([0x112233, 0x445566, 0x778899, 0xaabbcc]);
    assert.equal(m.first_byte(ptr, 4), 137);
    assert.equal(m.dims_packed(ptr, 4, 2), 2002);
  });

  // 4. Local `std/` warning (MOD003) on valid `std::png` import
  await runCase('local std/ folder produces MOD003 warning and uses compiler std', () => {
    const dir = path.join(tmp, 'local-std');
    fs.mkdirSync(path.join(dir, 'std'), { recursive: true });
    fs.writeFileSync(path.join(dir, 'std/png.smp'), 'mod png;\npub fn fake() u32 { ret 1; }\n');
    const app = path.join(dir, 'app.smp');
    fs.writeFileSync(app, 'mod app;\nuse std::png::{png_size};\npub fn f(b: []u8) bool { ret png_size(b).is_some(); }\n');
    const r = runSmp(['check', app, '--json']);
    assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
    const j = JSON.parse(r.stdout);
    assert.ok(j.diagnostics.some((d) => d.code === 'MOD003' && d.severity === 'warning'), r.stdout);
  });

  // 5. Symlink / junction escape blocked with EMB004; internal link allowed
  await runCase('embed symlink/junction containment (EMB004)', () => {
    const dir = path.join(tmp, 'link-test');
    const outsideDir = path.join(dir, 'outside');
    const appDir = path.join(dir, 'app');
    const insideDir = path.join(appDir, 'inside');
    fs.mkdirSync(outsideDir, { recursive: true });
    fs.mkdirSync(insideDir, { recursive: true });
    fs.writeFileSync(path.join(outsideDir, 'secret.key'), 'TOP_SECRET');
    fs.writeFileSync(path.join(insideDir, 'ok.txt'), 'safe');

    const linkType = process.platform === 'win32' ? 'junction' : 'dir';
    fs.symlinkSync(outsideDir, path.join(appDir, 'escape_dir'), linkType);
    fs.symlinkSync(insideDir, path.join(appDir, 'ok_dir'), linkType);

    const badApp = path.join(appDir, 'bad.smp');
    fs.writeFileSync(badApp, 'mod bad;\nconst K: []u8 = embed_bytes("escape_dir/secret.key");\n');
    const rBad = runSmp(['check', badApp, '--json']);
    assert.notEqual(rBad.status, 0, 'escape link should have failed');
    const jBad = JSON.parse(rBad.stdout);
    assert.ok(jBad.diagnostics.some((d) => d.code === 'EMB004'), rBad.stdout);

    const okApp = path.join(appDir, 'ok.smp');
    fs.writeFileSync(okApp, 'mod ok;\nconst S: str = embed_text("ok_dir/ok.txt");\npub fn n() usize { ret S.len; }\n');
    const rOk = runSmp(['check', okApp, '--json']);
    assert.equal(rOk.status, 0, `${rOk.stdout}\n${rOk.stderr}`);

    if (process.platform !== 'win32') {
      fs.symlinkSync(path.join(outsideDir, 'missing.key'), path.join(appDir, 'broken_out.key'));
      const brokenApp = path.join(appDir, 'broken.smp');
      fs.writeFileSync(brokenApp, 'mod broken;\nconst K: []u8 = embed_bytes("broken_out.key");\n');
      const rBroken = runSmp(['check', brokenApp, '--json']);
      assert.notEqual(rBroken.status, 0);
      assert.ok(JSON.parse(rBroken.stdout).diagnostics.some((d) => d.code === 'EMB004'), rBroken.stdout);
    }
  });

  // 6. 400 KB embedded binary file: fast check, no byte dump, standalone Rust, TCB001, wasm/JS, native test, cert bundle
  await runCase('400 KB embedded file: speed, no dump, standalone Rust, wasm+JS, verify+bundle', async () => {
    const dir = path.join(tmp, 'big-400k');
    fs.mkdirSync(dir, { recursive: true });
    const size = 409_600;
    const payload = Buffer.alloc(size);
    let x = 0x12345678;
    for (let i = 0; i < size; i++) {
      x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
      payload[i] = (x >>> 24) & 0xff;
    }
    const hostile = Buffer.from('unsafe { get_unchecked from_raw_parts transmute __smp_avx2_ target_feature( @smp-witness }');
    hostile.copy(payload, 1024);
    const bigPath = path.join(dir, 'big.bin');
    fs.writeFileSync(bigPath, payload);

    let expectedSum = 0;
    for (let i = 0; i < size; i++) expectedSum = (expectedSum + payload[i]) >>> 0;
    const expectedHeaderSum = payload[0] + payload[size - 1];
    const expectedByte123 = payload[123];

    const app = path.join(dir, 'big.smp');
    fs.writeFileSync(
      app,
      `mod big;
const FONT: []u8 = embed_bytes("big.bin");

@verify(bounds)
pub fn header_sum() u32 {
  ret (FONT[0] as u32) + (FONT[409599] as u32);
}

pub fn font_len() usize { ret FONT.len; }
pub fn font_checksum() u32 {
  let mut s: u32 = 0;
  for b in FONT {
    s = s.wrapping_add(b as u32);
  }
  ret s;
}
pub fn expr_123() u8 { ret embed_bytes("big.bin")[123]; }

test checks_400k {
  assert(font_len() == 409600);
  assert(header_sum() == ${expectedHeaderSum});
  assert(expr_123() == ${expectedByte123});
  assert(font_checksum() == ${expectedSum});
}
`
    );

    const tCheck0 = performance.now();
    const chk = runSmp(['check', app, '--json']);
    const checkMs = Math.round(performance.now() - tCheck0);
    assert.equal(chk.status, 0, `${chk.stdout}\n${chk.stderr}`);
    assert.ok(chk.stdout.length < 4096, `check --json too big (${chk.stdout.length} bytes)`);
    assert.ok(checkMs < 5000, `check on 400 KB embed took too long (${checkMs} ms)`);
    console.log(`  400 KB smp check --json: ${checkMs} ms (${chk.stdout.length} bytes output)`);

    const goals = runSmp(['query', 'goals', app, '--json']);
    assert.equal(goals.status, 0, goals.stderr);
    assert.ok(goals.stdout.length < 16384, `query goals too big (${goals.stdout.length} bytes)`);

    const rMod = runSmp(['build', app, '--target=rust-module', '-o', dir]);
    assert.equal(rMod.status, 0, `${rMod.stdout}\n${rMod.stderr}`);
    const rsText = fs.readFileSync(path.join(dir, 'big.rs'), 'utf8');
    assert.ok(rsText.includes('const __SMP_EMBED_0: &[u8] = b"'), 'expected standalone byte string literal');
    assert.ok(!rsText.includes('include_bytes!'), 'emitted Rust must stand alone without include_bytes!');
    assert.ok(!rsText.includes(dir), 'emitted Rust must not contain PC path');

    const tRes = runSmp(['test', app]);
    assert.equal(tRes.status, 0, `${tRes.stdout}\n${tRes.stderr}`);

    const wasmDir = path.join(dir, 'wasm');
    const wRes = runSmp(['build', app, '--target=wasm', '--release', '-o', wasmDir]);
    assert.equal(wRes.status, 0, `${wRes.stdout}\n${wRes.stderr}`);
    const { loadSchrimpWasm } = await import(pathToFileURL(path.join(wasmDir, 'big.mjs')));
    const m = await loadSchrimpWasm();
    assert.equal(m.font_len(), size);
    assert.equal(m.header_sum(), expectedHeaderSum);
    assert.equal(m.expr_123(), expectedByte123);
    assert.equal(m.font_checksum() >>> 0, expectedSum);

    const certDir = path.join(dir, 'cert');
    const vRes = runSmp(['verify', app, '--tv', `--emit-bundle=${certDir}`]);
    assert.equal(vRes.status, 0, `${vRes.stdout}\n${vRes.stderr}`);
    const certPath = path.join(certDir, 'big.smp.cert.json');
    const certRaw = fs.readFileSync(certPath, 'utf8');
    assert.ok(certRaw.length < 65536, `cert manifest too big (${certRaw.length} bytes)`);
    const cert = JSON.parse(certRaw);
    assert.deepEqual(cert.embedded_files, [{ file: 'big.bin', sha256: sha256Hex(payload) }]);
    for (const f of fs.readdirSync(certDir)) {
      if (f.endsWith('.smt2') || f.endsWith('.lean')) {
        const sz = fs.statSync(path.join(certDir, f)).size;
        assert.ok(sz < 65536, `proof file ${f} unexpectedly large (${sz} bytes)`);
      }
    }
    if (pyZ3) {
      const audit = spawnSync(pyZ3, [path.join(ROOT, 'scripts/verify-cert.py'), certPath], { encoding: 'utf8' });
      assert.equal(audit.status, 0, `${audit.stdout}\n${audit.stderr}`);
    }
  });

  // 7. Input change detection: CAS cache, Schrimp.lock, rust-module header, proof cache v2, cert bundle
  await runCase('changed embedded file is noticed by CAS, lockfile, rust-module, proof cache & certs', () => {
    const dir = path.join(tmp, 'invalidation');
    const cacheDir = path.join(dir, 'cas-cache');
    fs.mkdirSync(dir, { recursive: true });
    const env = { ...process.env, SCHRIMP_CACHE_DIR: cacheDir };
    const dataPath = path.join(dir, 'data.bin');
    const appPath = path.join(dir, 'app.smp');
    const lockPath = path.join(dir, 'Schrimp.lock');
    fs.writeFileSync(dataPath, 'AAAA');
    fs.writeFileSync(
      appPath,
      `mod app;
const DATA: []u8 = embed_bytes("data.bin");
@verify(bounds)
pub fn first() u8 { ret DATA[0]; }
fn main() {
  println(first().to_string() + "," + DATA.len.to_string());
}
`
    );

    // CAS miss -> hit -> miss after embedded file change
    const out1 = path.join(dir, 'out1');
    const b1 = runSmp(['build', appPath, '--target=native', '-o', out1], { cwd: dir, env });
    assert.equal(b1.status, 0, `${b1.stdout}\n${b1.stderr}`);
    assert.equal(JSON.parse(b1.stdout).cache_hit, false);
    assert.equal(spawnSync(path.join(out1, `app${exe}`), [], { encoding: 'utf8' }).stdout.trim(), '65,4');

    const out2 = path.join(dir, 'out2');
    const b2 = runSmp(['build', appPath, '--target=native', '-o', out2], { cwd: dir, env });
    assert.equal(b2.status, 0, `${b2.stdout}\n${b2.stderr}`);
    assert.equal(JSON.parse(b2.stdout).cache_hit, true);

    // Lockfile passes before change
    assert.equal(runSmp(['lock', appPath, '-o', lockPath], { cwd: dir, env }).status, 0);
    assert.equal(runSmp(['check', appPath, '--locked', `--lockfile=${lockPath}`, '--json'], { cwd: dir, env }).status, 0);

    // Rust-module header & cert root before change
    assert.equal(runSmp(['build', appPath, '--target=rust-module', '-o', path.join(dir, 'rm1')], { cwd: dir, env }).status, 0);
    const hdr1 = fs.readFileSync(path.join(dir, 'rm1/app.rs'), 'utf8').split('\n')[0];
    const v1 = runSmp(['verify', appPath, `--emit-bundle=${path.join(dir, 'c1')}`], { cwd: dir, env });
    assert.equal(v1.status, 0, `${v1.stdout}\n${v1.stderr}`);
    const root1 = JSON.parse(fs.readFileSync(path.join(dir, 'c1/app.smp.cert.json'), 'utf8')).cert_root_sha256;
    // Warm the v2 proof cache with the 4-byte file
    assert.equal(runSmp(['verify', appPath], { cwd: dir, env }).status, 0);

    // Mutate embedded file!
    fs.writeFileSync(dataPath, 'ZZ');

    // CAS must miss and emit new bytes
    const out3 = path.join(dir, 'out3');
    const b3 = runSmp(['build', appPath, '--target=native', '-o', out3], { cwd: dir, env });
    assert.equal(b3.status, 0, `${b3.stdout}\n${b3.stderr}`);
    assert.equal(JSON.parse(b3.stdout).cache_hit, false, 'CAS should miss after embedded file changed');
    assert.equal(spawnSync(path.join(out3, `app${exe}`), [], { encoding: 'utf8' }).stdout.trim(), '90,2');

    // Lockfile must fail with LOCK001
    const chkLock = runSmp(['check', appPath, '--locked', `--lockfile=${lockPath}`, '--json'], { cwd: dir, env });
    assert.notEqual(chkLock.status, 0);
    assert.ok(JSON.parse(chkLock.stdout).diagnostics.some((d) => d.code === 'LOCK001'), chkLock.stdout);

    // Rust-module header & cert root must change
    assert.equal(runSmp(['build', appPath, '--target=rust-module', '-o', path.join(dir, 'rm2')], { cwd: dir, env }).status, 0);
    const hdr2 = fs.readFileSync(path.join(dir, 'rm2/app.rs'), 'utf8').split('\n')[0];
    assert.notEqual(hdr1, hdr2, 'rust-module header must update when embedded file changes');

    const v2 = runSmp(['verify', appPath, `--emit-bundle=${path.join(dir, 'c2')}`], { cwd: dir, env });
    assert.equal(v2.status, 0, `${v2.stdout}\n${v2.stderr}`);
    const root2 = JSON.parse(fs.readFileSync(path.join(dir, 'c2/app.smp.cert.json'), 'utf8')).cert_root_sha256;
    assert.notEqual(root1, root2, 'cert_root_sha256 must change when embedded file changes');

    // Shrinking data.bin to 0 bytes must invalidate proof cache v2 and fail @verify(bounds) on DATA[0]
    fs.writeFileSync(dataPath, '');
    const v3 = runSmp(['verify', appPath], { cwd: dir, env });
    assert.notEqual(v3.status, 0, 'empty data.bin must fail @verify(bounds) on DATA[0]');
    const v3Json = JSON.parse(v3.stdout);
    assert.equal(v3Json.ok, false);
    assert.equal(v3Json.proof_cache.hits, 0, 'proof cache v2 must miss after embedded file changed');
    assert.equal(v3Json.cpu_functions[0].bounds_proved, false);
    const c3 = runSmp(['check', appPath, '--json'], { cwd: dir, env });
    assert.notEqual(c3.status, 0);
    assert.ok(JSON.parse(c3.stdout).diagnostics.some((d) => d.code === 'BND001'), c3.stdout);
  });

  console.log(JSON.stringify({ ok: true, passed: results.length, z3_audited: Boolean(pyZ3) }));
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
