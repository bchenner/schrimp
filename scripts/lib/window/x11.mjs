// The hand of a user with X11: xdotool for the mouse and the keys, xclip for the clipboard, ImageMagick for a picture.
import fs from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';

const KEYS = { Shift: 'shift', Control: 'ctrl', Alt: 'alt', Enter: 'Return', Escape: 'Escape', ArrowLeft: 'Left', Backspace: 'BackSpace' };

export function hand(title) {
  const x = (...args) => execFileSync('xdotool', args, { encoding: 'utf8', timeout: 20_000 }).trim();
  const id = x('search', '--sync', '--name', title).split('\n').at(-1);
  x('windowactivate', '--sync', id);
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
