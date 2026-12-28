// A real window: tests/programs/outside/window.smp on the screen, with a mouse, keys and the clipboard.
//
// It takes the mouse and the keyboard of the computer, so it only runs on a machine of the CI, or with `--here`.
// On Linux it needs a display (`xvfb-run`), a window manager, xdotool, wmctrl, xclip and ImageMagick.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn } from 'node:child_process';
import { runSmp } from './lib/smp-wasm.mjs';

if (!process.env.CI && !process.argv.includes('--here')) {
  console.log('skipped: this test takes the mouse and the keyboard. `--here` runs it anyway.');
  process.exit(0);
}
const ROOT = path.resolve(import.meta.dirname, '..');
const LIB = path.join(ROOT, 'scripts/lib/window');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-window-'));
const isMac = process.platform === 'darwin';
const isWindows = process.platform === 'win32';
const TITLE = 'Schrimp ✓';
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

/** Lines of a program, one after the other. */
function lines(p) {
  const all = [];
  let rest = '';
  p.stdout.setEncoding('utf8');
  p.stdout.on('data', (d) => { const parts = (rest + d).split(/\r?\n/); rest = parts.pop(); all.push(...parts); });
  return all;
}
async function until(what, f, ms = 15_000) {
  for (const end = Date.now() + ms; ;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`never came: ${what}`);
    await sleep(20);
  }
}

async function handFor(pid) {
  if (!isWindows && !isMac) return (await import('./lib/window/x11.mjs')).hand(TITLE);
  let p;
  if (isMac) {
    const tool = path.join(tmp, 'hand');
    execFileSync('swiftc', ['-O', '-o', tool, path.join(LIB, 'mac.swift')], { stdio: 'inherit' });
    p = spawn(tool, [String(pid)], { stdio: ['pipe', 'pipe', 'inherit'] });
  } else {
    p = spawn('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(LIB, 'windows.ps1'), '-Title', TITLE], { stdio: ['pipe', 'pipe', 'inherit'] });
  }
  const said = lines(p);
  let seen = 0;
  const answer = async () => { await until('an answer of the hand', () => said.length > seen, 60_000); return said[seen++]; };
  assert.equal(await answer(), 'ok');
  return { ask: async (line) => { p.stdin.write(`${line}\n`); return answer(); }, stop: () => p.stdin.end() };
}

/** A picture in the format BMP with 24 or 32 bits for a pixel. */
function bmp(file) {
  const b = fs.readFileSync(file);
  const [from, width, tall, bits] = [b.readUInt32LE(10), b.readInt32LE(18), b.readInt32LE(22), b.readUInt16LE(28)];
  const [height, row, bytes] = [Math.abs(tall), Math.ceil((width * bits) / 32) * 4, bits / 8];
  return { width, height, at: (x, y) => { const i = from + (tall < 0 ? y : height - 1 - y) * row + x * bytes; return [b[i + 2], b[i + 1], b[i]]; } };
}

const manifest = '[package]\nname = "window"\n[caps]\nallow = ["Screen", "Io"]\n';
fs.writeFileSync(path.join(tmp, 'Schrimp.toml'), manifest);
fs.copyFileSync(path.join(ROOT, 'tests/programs/outside/window.smp'), path.join(tmp, 'window.smp'));
const built = runSmp(['build', path.join(tmp, 'window.smp'), '--release', '-o', path.join(tmp, 'out')]);
assert.equal(built.status, 0, built.stdout + built.stderr);

const program = spawn(path.join(tmp, 'out', isWindows ? 'window.exe' : 'window'), ['60'], { stdio: ['ignore', 'pipe', 'inherit'] });
const code = new Promise((ok) => program.on('exit', (c, signal) => ok(signal ?? c)));
const said = lines(program);
let from = 0;
/** Waits for a line, and goes on behind it. */
const says = async (want) => {
  const is = (l) => (want instanceof RegExp ? want.test(l) : l === want);
  await until(`${want}`, () => said.slice(from).some(is)).catch((e) => { throw new Error(`${e.message}; it said:\n${said.slice(from).join('\n')}`); });
  const at = said.findIndex((l, i) => i >= from && is(l));
  from = at + 1;
  return said[at];
};
const steps = [];
try {
  const scale = Number(/^open \d+ x \d+ scale (.*)$/.exec(await says(/^open /))[1]);
  assert.equal(said[0], `open ${320 * scale} x ${200 * scale} scale ${scale.toFixed(2)}`);
  const hand = await handFor(program.pid);
  const does = async (line) => { const a = await hand.ask(line); assert.ok(!/^(failed|unknown|no )/.test(a), `${line}: ${a}`); return a; };
  const look = async (name, spots) => {
    // The picture on the screen comes a little after `show`.
    let wrong = [];
    await until('the right picture', async () => {
      await does(`shot ${path.join(tmp, name)}`);
      const p = bmp(path.join(tmp, name));
      const { width, height } = p;
      const near = (a, b) => a.every((v, i) => Math.abs(v - b[i]) <= 40);
      const [ground, frame, spot] = [[0x20, 0x60, 0xc0], [0xff, 0xd0, 0x00], [0xe0, 0x20, 0x20]];
      const want = [[width >> 1, height >> 1, ground], [width >> 1, 3, frame], [3, height >> 1, frame], [width - 4, height >> 1, frame], [width >> 1, height - 4, frame], [12, 12, ground], ...spots.map(([x, y]) => [x, y, spot])];
      wrong = want.filter(([x, y, c]) => !near(p.at(x, y), c)).map(([x, y, c]) => `${x},${y} is ${p.at(x, y)}, not ${c}`);
      return wrong.length === 0;
    }).catch((e) => { throw new Error(`${name}: ${e.message}: ${wrong.join('; ')}`); });
    steps.push(name);
  };
  const press = async (k) => { await does(`keydown ${k}`); await does(`keyup ${k}`); };

  await look('first.bmp', []);
  await does('move 60 50');
  await says(/^move 60,50$/);
  await does('down 0'); await does('up 0');
  await says('press 60,50 button 0 times 1'); await says('release 60,50 button 0 times 1');
  await does('down 0'); await does('up 0');
  await says('press 60,50 button 0 times 2'); await says('release 60,50 button 0 times 2');
  await look('click.bmp', [[60, 50]]);
  assert.equal(await does('title'), isMac ? await hand.ask('title') : '2 spots ✓');
  await does('move 120 90');
  await does('down 2'); await does('up 2');
  await says('press 120,90 button 2 times 1');
  await does('down 1'); await does('up 1');
  await says('press 120,90 button 1 times 1');
  await does('wheel 1');
  await says(/^wheel -?0\.0 [\d.]+$/);
  await does('wheel -1');
  await says(/^wheel -?0\.0 -[\d.]+$/);
  steps.push('mouse');

  await press('a');
  await says('key a'); await says('text a'); await says('up a');
  await does('keydown Shift'); await press('a'); await does('keyup Shift');
  await says('key shift+Shift'); await says('key shift+a'); await says('text A'); await says('up shift+a'); await says('up Shift');
  for (const k of ['Enter', 'ArrowLeft', 'F5', 'Backspace']) { await press(k); await says(`key ${k}`); await says(`up ${k}`); }
  await does('text ä€');
  const typed = [];
  while (typed.join('') !== 'ä€') typed.push((await says(/^text /)).slice(5));
  steps.push('keys');

  await does('keydown Control'); await press('c'); await does('keyup Control');
  await says('key ctrl+c');
  const file = path.join(tmp, 'clip.txt');
  await until('the text in the clipboard', async () => { await does(`paste ${file}`); return fs.readFileSync(file, 'utf8').replaceAll('\r\n', '\n').trimEnd() === 'from Schrimp ✓\nsecond line'; });
  // Long enough that X11 sends it in parts.
  const long = `other ä 😀 ${'0123456789'.repeat(60_000)} end`;
  fs.writeFileSync(file, long);
  await does(`copy ${file}`);
  await sleep(500);
  await does('keydown Control'); await press('v'); await does('keyup Control');
  assert.equal((await says(/^clipboard /)).trimEnd(), `clipboard [${long}]`);
  steps.push('clipboard');

  const [w, h] = [420 * scale, 280 * scale];
  await does(`size ${w} ${h}`);
  await says(`size ${w} x ${h} scale ${scale.toFixed(2)}`);
  await look('larger.bmp', [[60, 50], [120, 90]]);
  await does('close');
  await says('close'); await says('end');
  assert.equal(await code, 0);
  hand.stop();
  console.log(`ok   ${steps.join(', ')}; ${said.length} lines, scale ${scale}`);
} catch (e) {
  console.log(`FAIL after ${steps.join(', ') || 'nothing'}: ${e.message}\n--- said\n${said.map((l) => l.slice(0, 200)).join('\n')}`);
  process.exitCode = 1;
} finally {
  program.kill();
  // The pictures of a failure, for whoever looks into it.
  if (process.exitCode && process.env.CI) { fs.mkdirSync(path.join(ROOT, 'out/ci/window'), { recursive: true }); for (const f of fs.readdirSync(tmp)) if (/\.(bmp|png)$/.test(f)) fs.copyFileSync(path.join(tmp, f), path.join(ROOT, 'out/ci/window', f)); }
}
process.exit();
