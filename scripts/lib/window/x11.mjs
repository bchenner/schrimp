// The hand of a user with X11: xdotool for the mouse and the keys, xclip for the clipboard, ImageMagick for a picture.
import fs from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';

const KEYS = { Shift: 'Shift_L', Control: 'Control_L', Alt: 'Alt_L', Enter: 'Return', Escape: 'Escape', ArrowLeft: 'Left', Backspace: 'BackSpace' };
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

const RAW_KEY_PY = `
import ctypes, sys
x11 = ctypes.CDLL("libX11.so.6")
xtst = ctypes.CDLL("libXtst.so.6")
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XKeysymToKeycode.restype = ctypes.c_uint
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
d = x11.XOpenDisplay(None)
assert d, "XOpenDisplay failed"
ks = x11.XStringToKeysym(sys.argv[1].encode())
assert ks, f"unknown keysym: {sys.argv[1]}"
kc = x11.XKeysymToKeycode(d, ks)
assert kc, f"no keycode for: {sys.argv[1]}"
xtst.XTestFakeKeyEvent(d, kc, int(sys.argv[2]), 0)
x11.XSync(d, 0)
x11.XCloseDisplay(d)
`;

export async function hand(title) {
  const x = (...args) => {
    try { return execFileSync('xdotool', args, { encoding: 'utf8', timeout: 15_000 }).trim(); }
    catch (e) { throw new Error(`xdotool ${args.join(' ')}: ${e.message}${e.stderr ? ` (${String(e.stderr).trim()})` : ''}`); }
  };
  const rawKey = (name, down) => execFileSync('python3', ['-c', RAW_KEY_PY, KEYS[name] ?? name, down ? '1' : '0'], { encoding: 'utf8', timeout: 10_000 });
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
  const does = {
    move: (a, b) => x('mousemove', '--window', id, a, b),
    down: (b) => x('mousedown', button(b)),
    up: (b) => x('mouseup', button(b)),
    wheel: (n) => x('click', '--repeat', String(Math.abs(n)), n > 0 ? '5' : '4'),
    keydown: (k) => rawKey(k, true),
    keyup: (k) => rawKey(k, false),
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
