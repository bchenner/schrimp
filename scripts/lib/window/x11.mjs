// The hand of a user with X11: xdotool for the mouse and the keys, xclip for the clipboard, ImageMagick for a picture.
import fs from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';

const KEYS = { Shift: 'shift', Control: 'ctrl', Alt: 'alt', Enter: 'Return', Escape: 'Escape', ArrowLeft: 'Left', Backspace: 'BackSpace' };
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

export async function hand(title) {
  const x = (...args) => {
    try { return execFileSync('xdotool', args, { encoding: 'utf8', timeout: 15_000 }).trim(); }
    catch (e) { throw new Error(`xdotool ${args.join(' ')}: ${e.message}${e.stderr ? ` (${String(e.stderr).trim()})` : ''}`); }
  };
  let id = '';
  for (const end = Date.now() + 12_000; Date.now() < end && !id;) {
    for (const pattern of [title, '^Schrimp']) {
      try {
        const found = execFileSync('xdotool', ['search', '--onlyvisible', '--name', pattern], { encoding: 'utf8', timeout: 5_000 }).trim();
        if (found) { id = found.split('\n').at(-1); break; }
      } catch { /* not mapped yet */ }
    }
    if (!id) await sleep(50);
  }
  if (!id) {
    let list = '';
    try { list = execFileSync('wmctrl', ['-l'], { encoding: 'utf8', timeout: 5_000 }); } catch {}
    throw new Error(`no X11 window named ${JSON.stringify(title)}; wmctrl -l:\n${list}`);
  }
  // Avoid `--sync` on windowactivate: under Xvfb + openbox it can wait forever when the window is already active.
  x('windowactivate', id);
  try { x('windowfocus', id); } catch { /* openbox already focused it */ }
  await sleep(100);
  const button = (b) => String([1, 2, 3][b]);
  const key = (k) => KEYS[k] ?? k;
  const does = {
    move: (a, b) => x('mousemove', '--window', id, a, b),
    down: (b) => x('mousedown', button(b)),
    up: (b) => x('mouseup', button(b)),
    wheel: (n) => x('click', '--repeat', String(Math.abs(n)), n > 0 ? '5' : '4'),
    keydown: (k) => x('keydown', key(k)),
    keyup: (k) => x('keyup', key(k)),
    text: (...words) => x('type', words.join(' ')),
    size: (w, h) => x('windowsize', id, w, h),
    close: () => execFileSync('wmctrl', ['-i', '-c', id]),
    title: () => x('getwindowname', id),
    shot: (to) => execFileSync('import', ['-window', id, `BMP3:${to}`]),
    copy: (from) => spawn('xclip', ['-selection', 'clipboard', '-i', from], { stdio: 'ignore', detached: true }).unref(),
    paste: (to) => fs.writeFileSync(to, execFileSync('xclip', ['-selection', 'clipboard', '-o'], { timeout: 10_000, maxBuffer: 1 << 28 })),
  };
  return { ask: async (line) => { const [what, ...args] = line.split(' '); return String(does[what](...args) ?? 'ok'); }, stop() {} };
}
