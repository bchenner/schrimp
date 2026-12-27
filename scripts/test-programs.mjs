// Whole programs with real files, arguments, input and exit codes.
//
// usage: node scripts/test-programs.mjs [part of a name]
//
// With `SMP_TEST_INTERNET=1` it also asks real servers, which may be away.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { findSmp, runSmp } from './lib/smp-wasm.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-programs-'));
const exe = process.platform === 'win32' ? '.exe' : '';
const LIMIT = { encoding: 'utf8', timeout: 60_000, maxBuffer: 1 << 26 };

const built = new Map();
function build(file, ...args) {
  const key = [file, ...args].join(' ');
  if (!built.has(key)) {
    const out = path.join(tmp, `out${built.size}`);
    const r = runSmp(['build', path.resolve(ROOT, file), '-o', out, ...args]);
    assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
    built.set(key, path.join(out, path.basename(file, '.smp') + exe));
  }
  return built.get(key);
}
// A program made from text, in a folder of its own.
function written(name, text, manifest) {
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, `${name}.smp`), text);
  if (manifest) fs.writeFileSync(path.join(dir, 'Schrimp.toml'), manifest);
  return path.join(dir, `${name}.smp`);
}
const run = (program, args = [], input = '') => {
  const r = spawnSync(program, args, { ...LIMIT, input });
  return { code: r.status, out: r.stdout, err: r.stderr };
};
// A program that needs more than the packages of this repo may do.
function outside(name, caps) {
  const text = fs.readFileSync(path.join(ROOT, `tests/programs/outside/${name}.smp`), 'utf8');
  return written(name, text, `[package]\nname = "${name}"\n[caps]\nallow = [${caps.map((c) => `"${c}"`).join(', ')}]\n`);
}
// A web server in a process of its own, with its address.
async function server(...args) {
  const p = spawn(process.execPath, [path.join(ROOT, 'scripts/lib/test-server.mjs'), ...args], { stdio: ['pipe', 'pipe', 'inherit'] });
  const port = String(await new Promise((ok) => p.stdout.once('data', ok))).trim();
  return { port, at: `http${args.length ? 's' : ''}://127.0.0.1:${port}`, stop: () => p.stdin.end() };
}
const refused = (file) => {
  const r = runSmp(['check', file]);
  assert.notEqual(r.status, 0, 'smp check must refuse it');
  return r.stdout + r.stderr;
};

const tests = {
  'the examples and programs pass their own tests, also under --dst'() {
    for (const f of ['examples/dupes.smp', 'tests/programs/talk.smp', 'tests/programs/files.smp', 'tests/programs/entries.smp']) {
      for (const args of [[], ['--dst', '--seed=7', '--runs=3']]) {
        const r = runSmp(['test', path.join(ROOT, f), ...args]);
        assert.equal(r.status, 0, `${f} ${args}\n${r.stdout}\n${r.stderr}`);
      }
    }
  },

  'files: the disk and the memory of a test do and say the same'() {
    const program = build('tests/programs/files.smp', '--release');
    let steps = 0;
    const seen = new Set();
    for (let seed = 1; seed <= 25; seed++) {
      const t = runSmp(['test', path.join(ROOT, 'tests/programs/files.smp'), '--dst', `--seed=${seed}`, '--runs=1']);
      assert.equal(t.status, 0, t.stdout + t.stderr);
      const memory = /LOG\r?\n([^]*?)END/.exec(t.stdout)?.[1].split(/\r?\n/);
      assert.ok(memory?.length > 400, t.stdout);
      const r = run(program, [path.join(tmp, `work${seed}`).replaceAll('\\', '/'), String(seed), '400']);
      assert.deepEqual([r.code, r.err], [0, '']);
      const disk = r.out.split('\n');
      for (const [i, line] of disk.entries()) {
        assert.equal(line, memory[i], `seed ${seed}, step ${i}: the disk gives the first, the memory the second`);
        seen.add(line.replace(/^\d+ \S+ (rename)?.*?: ([a-z ]*).*/, '$1 $2').trim());
        steps++;
      }
    }
    for (const what of ['ok', 'no such file or folder', 'it is a folder', 'not a folder', 'there is one with this name', 'the folder is not empty', 'rename ok', 'rename a folder cannot go into itself']) {
      assert.ok(seen.has(what), `never seen: ${what}, only ${[...seen]}`);
    }
    console.log(`     ${steps} steps, the same`);
  },

  'arguments, lines, text, exit codes and errors'() {
    for (const args of [[], ['--release']]) {
      const talk = build('tests/programs/talk.smp', ...args);
      assert.deepEqual(run(talk, ['args', 'two words', '', 'ä ✓', '--x=1']), { code: 0, out: '0=args\n1=two words\n2=\n3=ä ✓\n4=--x=1\n', err: '' });
      assert.equal(run(talk, ['lines'], 'one\r\ntwo\n\nlä✓st').out, '> 1[one]\n> 2[two]\n> 3[]\n> 4[lä✓st]\n> end\n');
      assert.equal(run(talk, ['lines'], '').out, '> end\n');
      assert.equal(run(talk, ['first'], 'a\nb\r\nc').out, 'a|b\r\nc\n');
      assert.deepEqual(run(talk, ['lines'], Buffer.from([97, 10, 0xff, 10])), { code: 1, out: '> 1[a]\n> ', err: 'error: the input is not a text in UTF-8\n' });
      assert.deepEqual(run(talk, ['both']), { code: 0, out: 'to the output\n', err: 'to the error output\n' });
      assert.equal(run(talk, ['values']).out, 'a text\nno quotes\nSome("quotes")\n5\n');
      assert.deepEqual(run(talk, ['fail']), { code: 1, out: '', err: 'error: it went wrong\n' });
      for (const [given, code] of [[0, 0], [3, 3], [255, 255], [256, 255], [-1, 255]]) {
        assert.equal(run(talk, ['code', String(given)]).code, code, `exit code ${given}`);
      }
      const trap = run(talk, ['trap']);
      assert.ok(trap.code !== 0 && trap.err.includes('index out of bounds'), trap.err);
    }
  },

  'entries: loops over text, parts of a text, and the message for a part that is not there'() {
    for (const args of [[], ['--release']]) {
      const entries = build('tests/programs/entries.smp', ...args);
      assert.deepEqual(run(entries, ['a=one', ' b = two']), { code: 0, out: 'a\non\nfalse ne\nb\ntw\ntrue wo\n406\n', err: '' });
      for (const [arg, why] of [['b=äö', '1..4 of a text: byte 1 is inside of a character'], ['b=1', '0..2 of a text: it has 1 bytes']]) {
        const trap = run(entries, [arg]);
        assert.ok(trap.code !== 0 && trap.err.includes(`cannot take the part ${why}`), trap.err);
      }
    }
  },

  'random numbers are others in every run of a program, and the same in every test'() {
    const talk = build('tests/programs/talk.smp');
    const got = new Set([1, 2, 3, 4].map(() => run(talk, ['random']).out));
    assert.equal(got.size, 4);
    const f = written('same', 'mod same;\ntest a { println(dst_rng().next_u64()); }\n');
    const first = [1, 2].map(() => runSmp(['test', f]).stdout.split('\n')[0]);
    assert.equal(first[0], first[1]);
  },

  async 'a program whose reader leaves ends without an error'() {
    const talk = build('tests/programs/talk.smp');
    const one = async () => {
      const p = spawn(talk, ['endless'], { stdio: ['ignore', 'pipe', 'pipe'] });
      let err = '';
      p.stderr.on('data', (d) => { err += d; });
      p.stdout.once('data', () => p.stdout.destroy());
      const late = setTimeout(() => p.kill('SIGKILL'), 30_000);
      const code = await new Promise((done) => p.on('close', done));
      clearTimeout(late);
      assert.deepEqual([code, err], [0, '']);
    };
    // Which error the program gets depends on the moment: 4 of 100 get another one on macOS.
    for (let i = 0; i < 16; i++) await Promise.all(Array.from({ length: 8 }, one));
  },

  'smp run: the arguments behind `--`, only the output of the program, and its exit code'() {
    const talk = path.join(ROOT, 'tests/programs/talk.smp');
    for (let i = 0; i < 2; i++) {
      const r = spawnSync(findSmp(), ['run', talk, '--', 'args', '--release', '--'], LIMIT);
      assert.deepEqual([r.status, r.stdout], [0, '0=args\n1=--release\n2=--\n'], r.stderr);
    }
    assert.equal(spawnSync(findSmp(), ['run', talk, '--', 'code', '7'], LIMIT).status, 7);
    const wrong = spawnSync(findSmp(), ['run', talk, 'args'], LIMIT);
    assert.ok(wrong.status === 2 && wrong.stderr.includes('--'), wrong.stderr);
  },

  'dupes: finds equal files in real folders'() {
    const dupes = build('examples/dupes.smp', '--release');
    const dir = path.join(tmp, 'photos').replaceAll('\\', '/');
    fs.mkdirSync(`${dir}/old/älter`, { recursive: true });
    const big = Buffer.alloc(3 * 1048576 + 5, 'abc');
    fs.writeFileSync(`${dir}/big.bin`, big);
    fs.writeFileSync(`${dir}/old/älter/copy ✓.bin`, big);
    big[2 * 1048576] ^= 1;
    fs.writeFileSync(`${dir}/old/one byte.bin`, big);
    fs.writeFileSync(`${dir}/a.txt`, 'hello');
    fs.writeFileSync(`${dir}/old/b.txt`, 'hello');
    fs.writeFileSync(`${dir}/old/empty`, '');
    // A link back to the top must not make it go round.
    fs.symlinkSync(dir, `${dir}/old/loop`, 'junction');
    const want = `2 files of 3.1 MB are the same:\n  ${dir}/big.bin\n  ${dir}/old/älter/copy ✓.bin\n2 files of 5 bytes are the same:\n  ${dir}/a.txt\n  ${dir}/old/b.txt\n5 files, 2 groups of equal ones, 3.1 MB could be free\n`;
    assert.deepEqual(run(dupes, [dir]), { code: 0, out: want, err: '' });
    assert.deepEqual(run(dupes, ['--min=100'], `${dir}\n`).out, `Which folder? ${want.replace(/2 files of 5[^]*b.txt\n/, '').replace('5 files, 2 groups', '3 files, 1 group')}`);
    assert.deepEqual(run(dupes, [dir, `${dir}/old`, `${dir}/`]).out, want);
    const report = `${dir}/old/report.txt`;
    assert.equal(run(dupes, [dir, `--report=${report}`]).out, `written to ${report}\n`);
    assert.equal(fs.readFileSync(report, 'utf8'), want);
    assert.deepEqual(run(dupes, [`${dir}/none`]), { code: 1, out: '', err: `error: no such folder: ${dir}/none\n` });
    assert.equal(run(dupes, ['--fast']).code, 1);
  },

  'variables of the system, for a package that may read them'() {
    const text = `mod vars;
fn main(cap env: Env, cap io: Io) { io.println(env.var("SMP_TEST_VALUE").unwrap_or("none")); }
test one { dst_set_env("SMP_TEST_VALUE", "mine"); main(dst_env(), dst_io()); assert(dst_output() == "mine\\n"); }
test two { main(dst_env(), dst_io()); assert(dst_output() == "none\\n"); }
`;
    const f = written('vars', text, '[package]\nname = "vars"\n[caps]\nallow = ["Env", "Io"]\n');
    const env = { ...process.env, SMP_TEST_VALUE: 'ä from outside' };
    const t = runSmp(['test', f], { env });
    assert.equal(t.status, 0, t.stdout + t.stderr);
    assert.equal(spawnSync(findSmp(), ['run', f], { ...LIMIT, env }).stdout, 'ä from outside\n');
    assert.match(refused(written('novars', text.replace('mod vars', 'mod novars'), '[package]\nname = "novars"\n[caps]\nallow = ["Io"]\n')), /CAP003/);
  },

  'other programs: arguments, input, both outputs, exit codes and what is wrong'() {
    const t = runSmp(['test', outside('start', ['Io', 'Exec'])]);
    assert.equal(t.status, 0, t.stdout + t.stderr);
    const node = process.execPath;
    for (const args of [[], ['--release']]) {
      const start = build(outside('start', ['Io', 'Exec']), ...args);
      const js = (how, code, ...rest) => [how, node, '-e', code, ...rest];
      const words = ['two words', '', 'a"b', '$HOME %PATH% *', 'back\\', 'ä ✓', '--x=1', "it's", 'a\nb'];
      assert.deepEqual(run(start, js('run', 'console.log(JSON.stringify(process.argv.slice(1)))', '--', ...words)), { code: 0, out: `${JSON.stringify(words)}\n`, err: '' });
      // Without an input there is none, so nobody waits for the keyboard.
      assert.equal(run(start, js('run', 'console.log(require("fs").readFileSync(0).length)'), 'mine').out, '0\n');
      const zeros = `process.stdin.on('data', (d) => process.stdout.write(d)); process.stdin.on('end', () => process.stdout.write(Buffer.from([0, 255, 10])))`;
      assert.equal(run(start, js('outcome', zeros), 'a\0b').out, 'code 0\nout no text\nsum 460\nerr \n');
      assert.deepEqual(run(start, js('run', zeros)), { code: 1, out: '', err: `error: the output is not a text in UTF-8: ${node}\n` });
      // More than a pipe holds, in all three directions at once.
      const all = `process.stdin.on('data', (d) => { process.stdout.write(d); process.stderr.write(d); })`;
      assert.equal(run(start, js('outcome', all), 'x'.repeat(3_000_000)).out, 'code 0\n3000000 and 3000000\n');
      // And it may end without reading any of it.
      assert.equal(run(start, js('outcome', 'process.exit(3)'), 'x'.repeat(3_000_000)).out, 'code 3\nout \nsum 0\nerr \n');
      const bad = `console.log('out'); console.error('first\\nthe reason\\n'); process.exitCode = 7`;
      assert.equal(run(start, js('outcome', bad)).out, 'code 7\nout out\n\nsum 354\nerr first\nthe reason\n\n\n');
      assert.deepEqual(run(start, js('run', bad)), { code: 1, out: '', err: `error: ${node} ended with 7: the reason\n` });
      assert.deepEqual(run(start, js('show', 'console.log("seen"); console.error("this too")')), { code: 0, out: 'seen\nafter\n', err: 'this too\n' });
      assert.deepEqual(run(start, js('show', 'process.exit(2)')), { code: 1, out: '', err: `error: ${node} ended with 2\n` });
      assert.equal(run(start, js('show', 'process.stdin.pipe(process.stdout)'), 'for the other').out, 'for the other' + 'after\n');
      // In another folder, with another variable.
      const there = path.join(tmp, 'a folder');
      fs.mkdirSync(there, { recursive: true });
      const where = 'console.log(require("path").basename(process.cwd()), process.env.SMP_TEST_X, process.env.SMP_TEST_Y)';
      const inside = (...args) => spawnSync(start, ['in', ...args, '30', node, '-e', where], { ...LIMIT, env: { ...process.env, SMP_TEST_X: 'x', SMP_TEST_Y: 'y' } });
      assert.equal(inside(there, 'SMP_TEST_Y=a=b ä', 'kept').stdout, '0[a folder x a=b ä\n]\n');
      assert.equal(inside(there, 'SMP_TEST_Y=', 'shown').stdout, 'a folder x \n0[]\n');
      assert.equal(inside(`${there}/none`, 'A=', 'kept').stderr, `error: no such folder: ${there}/none\n`);
      assert.equal(inside(there, 'KEY', 'kept').stderr, 'error: a variable is `NAME=value`: KEY\n');
      // One that does not end, and one that ends while something it has started still holds its output.
      const slow = 'setTimeout(() => {}, 8000)';
      const leaves = `require("child_process").spawn(process.execPath, ["-e", "${slow}"], { stdio: "inherit", detached: true }).unref()`;
      for (const code of [slow, leaves]) {
        const since = Date.now();
        const r = run(start, ['in', '.', 'A=', 'kept', '1', node, '-e', code]);
        assert.deepEqual([r.code, r.err], [1, `error: no end after 1 seconds: ${node}\n`]);
        assert.ok(Date.now() - since < 5000, `${Date.now() - since} ms`);
      }
      for (const how of ['run', 'show']) assert.equal(run(start, [how, 'no-such-program-here']).err, 'error: no such program: no-such-program-here\n');
      if (process.platform !== 'win32') {
        assert.equal(run(start, js('run', 'process.kill(process.pid, "SIGKILL")')).err, `error: ${node} ended with 137\n`);
        assert.equal(run(start, ['run', '/etc/hosts']).err, 'error: no permission: /etc/hosts\n');
      }
      // A name is looked up in `PATH`, a path is not.
      const windows = process.platform === 'win32';
      const tool = path.join(tmp, windows ? 'my tool.cmd' : 'my tool');
      fs.writeFileSync(tool, windows ? '@echo off\r\necho it got %1\r\n' : '#!/bin/sh\necho "it got $1"\n', { mode: 0o755 });
      const from = (how, PATH) => spawnSync(start, ['run', how + path.basename(tool), 'a&b'], { ...LIMIT, cwd: tmp, env: { ...process.env, Path: PATH, PATH } });
      // An empty `PATH` is the current folder on Unix.
      const nowhere = path.join(tmp, 'none');
      const said = windows ? 'it got "a&b"\r\n' : 'it got a&b\n';
      for (const r of [from('', tmp), from('./', nowhere), from('none/../', nowhere), from(`${tmp}/`, nowhere)]) assert.deepEqual([r.stdout, r.stderr], [said, '']);
      const elsewhere = spawnSync(start, ['in', there, 'A=', 'kept', '0', `./${path.basename(tool)}`, 'x'], { ...LIMIT, cwd: tmp });
      assert.equal(elsewhere.stdout, `0[it got x${windows ? '\r' : ''}\n]\n`, elsewhere.stderr);
      assert.equal(from('', nowhere).stderr, `error: no such program: ${path.basename(tool)}\n`);
      // Nothing of the words is a command for a shell.
      assert.equal(run(start, ['run', `${node} --version`]).code, 1);
    }
  },

  async 'the network: what a server gets and what comes back'() {
    const file = outside('ask', ['Io', 'Net']);
    for (const args of [[], ['--dst', '--seed=3', '--runs=2']]) {
      const t = runSmp(['test', file, ...args]);
      assert.equal(t.status, 0, t.stdout + t.stderr);
    }
    const ask = build(outside('ask', ['Io', 'Net']), '--release');
    const [here, other] = [await server(), await server()];
    const { at } = here;
    const out = (method, url, args = [], input = '') => {
      const r = run(ask, [method, url, ...args], input);
      assert.deepEqual([r.code, r.err], [0, ''], `${method} ${url}`);
      return r.out;
    };
    const why = (method, url, ...args) => {
      const r = run(ask, [method, url, ...args]);
      assert.deepEqual([r.code, r.out], [1, ''], `${method} ${url}`);
      return r.err.replace(/^error: /, '').trimEnd().replace(at, '');
    };
    // What the server saw, without the headers that only one of the systems sends.
    const seen = (...args) => out(...args).split('\n').filter((l) => !/^connection: keep-alive$/i.test(l)).join('\n');
    const usual = ['accept: */*', 'user-agent: schrimp'];
    const got = (first, headers, body) => ['200', ...[first, ...headers].sort(), `body ${body}`, ''].join('\n');
    try {
      assert.equal(run(ask, ['text', `${at}/hello`]).out, 'hello\n');
      assert.equal(run(ask, ['text', `${at}/status?code=404&key=secret`]).err, `error: the answer is 404: ${at}/status\n`);
      assert.equal(seen('GET', `${at}/echo?a=1&b=%20x#part`), got('GET /echo?a=1&b=%20x', usual, ''));
      assert.equal(out('GET', at), '404\nnot here');
      assert.equal(out('GET', `${at}?a`), '404\nnot here');
      assert.equal(seen('GET', `${at}/echo`, ['--header=X-Mine: a: b', '--header=accept: text/html', '--header=X-Empty:']),
        got('GET /echo', ['accept: text/html', 'user-agent: schrimp', 'x-empty: ', 'x-mine: a: b'], ''));
      for (const method of ['POST', 'PUT', 'PATCH', 'DELETE', 'GET']) {
        assert.equal(seen(method, `${at}/echo`, ['--body', '--header=Content-Type: text/x'], 'a\0ä'),
          got(`${method} /echo`, [...usual, 'content-length: 4', 'content-type: text/x'], '6100c3a4'), method);
      }
      assert.equal(seen('POST', `${at}/echo`), got('POST /echo', [...usual, 'content-length: 0'], ''));
      const long = 'y'.repeat(3_000_000);
      assert.match(out('POST', `${at}/echo`, ['--body'], long), /^200\n6000\d{3} bytes\n$/);
      assert.equal(out('HEAD', `${at}/hello`), '200\n');
      for (const code of [400, 401, 403, 404, 407, 418, 500, 503]) assert.equal(out('GET', `${at}/status?code=${code}`), `${code}\nwhat it says`);
      for (const code of [204, 304]) assert.equal(out('GET', `${at}/status?code=${code}`), `${code}\n`);
      assert.equal(out('GET', `${at}/headers`), '200\nX-One=a: b\nx-empty=\nx');
      assert.equal(out('GET', `${at}/bytes`), '200\nthe answer is not a text in UTF-8, 5 bytes\n');
      assert.equal(out('GET', `${at}/many?n=3000000`, ['--most=3000000']), '200\n3000000 bytes\n');

      // Addresses that lead on.
      const to = (url, code = 302) => `${at}/to?code=${code}&url=${encodeURIComponent(url)}`;
      for (const url of ['/hello', 'hello', `//127.0.0.1:${here.port}/hello`, `${at}/hello`, './hello#x']) assert.equal(out('GET', to(url)), '200\nhello\n', url);
      const secrets = ['--header=Authorization: mine', '--header=Cookie: c=1', '--header=X-A: b', '--header=Content-Type: text/x'];
      const kept = [...usual, 'authorization: mine', 'cookie: c=1', 'x-a: b'];
      for (const code of [301, 302, 303]) assert.equal(seen('POST', to('/echo', code), [...secrets, '--body'], 'x'), got('GET /echo', kept, ''), code);
      for (const code of [307, 308]) assert.equal(seen('POST', to('/echo', code), [...secrets, '--body'], 'x'), got('POST /echo', [...kept, 'content-length: 1', 'content-type: text/x'], '78'), code);
      assert.equal(seen('GET', to(`${other.at}/echo`), secrets), got('GET /echo', [...usual, 'x-a: b', 'content-type: text/x'], ''));
      assert.equal(why('GET', `${at}/loop`), 'the address leads on more than 10 times: /loop');
      assert.match(why('GET', to('file:///etc/passwd')), /^an address begins with/);

      // What goes wrong.
      const since = Date.now();
      assert.equal(why('GET', `${at}/late`, '--seconds=1'), 'no answer in time: /late');
      assert.equal(why('GET', `${at}/drip`, '--seconds=1'), 'no answer in time: /drip');
      assert.ok(Date.now() - since < 4000, `${Date.now() - since} ms for two seconds`);
      assert.equal(why('GET', `${at}/many?n=3000000`, '--most=2999999'), 'the answer has more than 2999999 bytes: /many');
      for (const p of ['/cut', '/cut?parts', '/nothing']) assert.equal(why('GET', at + p), `the connection broke: ${p.split('?')[0]}`);
      assert.equal(why('GET', 'http://127.0.0.1:1/x?key=secret'), 'cannot connect: http://127.0.0.1:1/x');
      assert.equal(why('GET', 'http://no-such-host.invalid/?key=secret'), 'no such host: http://no-such-host.invalid/');
      assert.match(why('GET', `${at}/hello`, '--header=X: a\r\nY: b'), /^a header is `Name: value`/);
      assert.match(why('GET', `${at}/hello`, '--header=Host: b'), /made for you/);
      assert.match(why('GET', `${at}/hello /x`), /no spaces/);
      assert.match(why('GET', 'http://me:secret@127.0.0.1/'), /^an address has no name and password: use a header `Authorization`$/);
      for (const m of ['get', 'CONNECT', '', 'GET /']) assert.match(why(m, `${at}/hello`), /^not a method/);
    } finally {
      here.stop();
      other.stop();
    }
  },

  async 'links: finds dead links in a real repository, with git and a server'() {
    const file = outside('links', ['Fs', 'Io', 'Exec', 'Net']);
    for (const args of [[], ['--dst', '--seed=5', '--runs=3']]) {
      const t = runSmp(['test', file, ...args]);
      assert.equal(t.status, 0, t.stdout + t.stderr);
    }
    const links = build(file, '--release');
    const repo = path.join(tmp, 'a repo');
    fs.mkdirSync(path.join(repo, 'ä'), { recursive: true });
    const s = await server();
    try {
      fs.writeFileSync(path.join(repo, 'a.md'), `${s.at}/hello (${s.at}/status?code=404&key=1)\n\n<${s.at}/none>, ${s.at}/to?url=/hello.\n`);
      fs.writeFileSync(path.join(repo, 'ä', 'ö.txt'), `x ${s.at}/none#part\r\n${s.at}/nothing ${s.at}/skipped\n`);
      fs.writeFileSync(path.join(repo, 'picture.png'), Buffer.from([0xff, 0xd8, 10]));
      fs.writeFileSync(path.join(repo, 'not in git.md'), `${s.at}/other`);
      const git = (...args) => assert.equal(spawnSync('git', ['-C', repo, ...args], LIMIT).status, 0);
      git('init', '-q');
      git('add', 'a.md', 'ä', 'picture.png');
      const want = `404  ${s.at}/status?code=404&key=1\n    a.md:1\n404  ${s.at}/none\n    a.md:3\n    ä/ö.txt:1\nthe connection broke  ${s.at}/nothing\n    ä/ö.txt:2\n5 links in 3 files, 3 dead\n`;
      assert.deepEqual(run(links, [repo, `--skip=${s.at}/skipped`]), { code: 1, out: want, err: '' });
      assert.deepEqual(run(links, [repo, `--skip=${s.at}`]), { code: 0, out: '0 links in 3 files, 0 dead\n', err: '' });
      assert.match(run(links, [tmp]).err, /^error: git ended with 128: fatal: /);
    } finally {
      s.stop();
    }
  },

  async 'outdated: reads the package.json of projects and asks a registry'() {
    const file = outside('outdated', ['Fs', 'Io', 'Net']);
    for (const args of [[], ['--dst', '--seed=5', '--runs=3']]) {
      const t = runSmp(['test', file, ...args]);
      assert.equal(t.status, 0, t.stdout + t.stderr);
    }
    const outdated = build(file, '--release');
    const s = await server();
    const project = (name, text) => {
      const folder = path.join(tmp, name).replaceAll('\\', '/');
      fs.mkdirSync(folder, { recursive: true });
      fs.writeFileSync(`${folder}/package.json`, typeof text === 'string' ? text : JSON.stringify(text, null, 2));
      return folder;
    };
    try {
      const registry = `--registry=${s.at}/packages`;
      const one = project('one', { name: 'ä one', dependencies: { x: '^1.2.0', '@s/y': '2.0.0' }, scripts: { a: 'b' } });
      const two = project('two', { devDependencies: { x: '1.3.0' } });
      const three = project('three', { dependencies: { x: '~1.0', gone: '1.0.0', bad: '1.0.0' } });
      const table = 'ä one\n  @s/y       2.0.0 -> 3.0.0-rc.1  (major)\n  x         ^1.2.0 -> 1.3.0\n';
      assert.deepEqual(run(outdated, [one, two, registry]), { code: 1, out: `${table}2 packages have a newer version\n`, err: '' });
      assert.deepEqual(run(outdated, [two, registry]), { code: 0, out: '0 packages have a newer version\n', err: '' });
      const r = run(outdated, [three, registry, '--json', '--jobs=1']);
      assert.equal(r.code, 2);
      assert.deepEqual(JSON.parse(r.out), [{ project: three, package: 'x', has: '~1.0', latest: '1.3.0', major: false }]);
      assert.equal(r.err, `bad: field \`version\`: expected a text but found a number at line 1, column 13\ngone: the answer is 404: ${s.at}/packages/gone/latest\n`);
      assert.match(run(outdated, [project('four', '{"dependencies": ["x"]}'), registry]).err, /^error: .*\/four\/package\.json: field `dependencies`: /);
      assert.deepEqual(run(outdated, ['--jobs=0']), { code: 1, out: '', err: 'error: not a number of jobs: 0\n' });
    } finally {
      s.stop();
    }
  },

  async 'the network: a certificate that nobody vouches for is refused'() {
    const [key, cert] = ['key.pem', 'cert.pem'].map((f) => path.join(tmp, f));
    const made = spawnSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', key, '-out', cert], LIMIT);
    if (made.error && !process.env.CI) return console.log('     no openssl here, not tested');
    assert.equal(made.status, 0, made.stderr);
    const ask = build(outside('ask', ['Io', 'Net']), '--release');
    const s = await server(key, cert);
    try {
      const r = run(ask, ['GET', `${s.at}/hello`]);
      assert.deepEqual([r.code, r.out, r.err], [1, '', `error: no safe connection, the certificate may be wrong: ${s.at}/hello\n`]);
    } finally {
      s.stop();
    }
    if (process.env.SMP_TEST_INTERNET !== '1') return;
    assert.match(run(ask, ['text', 'https://example.com/']).out, /Example Domain/);
    assert.match(run(ask, ['GET', 'http://github.com/']).out, /^200\n/);
    for (const host of ['expired', 'wrong.host', 'self-signed', 'untrusted-root']) {
      assert.match(run(ask, ['GET', `https://${host}.badssl.com/`]).err, /^error: no safe connection/, host);
    }
    console.log('     real servers too');
  },

  'the programs in the docs are right, and their tests pass'() {
    let blocks = 0;
    for (const doc of ['SPEC.md', 'skills/schrimp/SKILL.md', 'skills/schrimp-gpu/SKILL.md']) {
      const text = fs.readFileSync(path.join(ROOT, doc), 'utf8').replaceAll('\r\n', '\n');
      for (const m of text.matchAll(/^```(?:schrimp|rust)\n([^]*?)^```$/gm)) {
        // A piece of a function is not a program.
        if (!/^(pub |gpu )?fn |^mod /m.test(m[1])) continue;
        const at = `${doc}:${text.slice(0, m.index).split('\n').length}`;
        const dir = path.join(tmp, `doc${blocks++}`);
        fs.mkdirSync(dir);
        // `// shared.smp` begins a file.
        const parts = m[1].split(/^\/\/ (\w+)\.smp.*$/m);
        const files = parts.length > 1 ? parts.slice(1) : ['main', m[1]];
        for (let i = 0; i < files.length; i += 2) fs.writeFileSync(path.join(dir, `${files[i]}.smp`), files[i + 1]);
        const main = path.join(dir, `${files.at(-2)}.smp`);
        const r = runSmp([/^test /m.test(m[1]) ? 'test' : 'check', main]);
        assert.equal(r.status, 0, `${at}\n${r.stdout}\n${r.stderr}`);
      }
    }
    assert.ok(blocks >= 8, `only ${blocks} programs found`);
    const spec = fs.readFileSync(path.join(ROOT, 'SPEC.md'), 'utf8').replaceAll('\r\n', '\n');
    const [compact, human] = [...spec.slice(spec.indexOf('\n## 8.')).matchAll(/^```schrimp\n([^]*?)^```$/gm)].map((m) => m[1]);
    const f = written('blend', human);
    assert.equal(runSmp(['fmt', f, '--compact']).stdout.trim(), compact.trim());
    assert.equal(runSmp(['fmt', written('blend', compact), '--human']).stdout.trim(), human.trim());
  },

  // `test-window.mjs` has the one on the screen, on a machine of the CI.
  'a window: its test is in memory, the program starts without one, and says so if there is no screen'() {
    const file = outside('window', ['Screen', 'Io']);
    for (const args of [[], ['--dst', '--seed=5', '--runs=3']]) {
      const t = runSmp(['test', file, ...args]);
      assert.equal(t.status, 0, t.stdout + t.stderr);
    }
    const window = build(file, '--release');
    // On a Mac the program runs on its second thread, and still ends with its own exit code.
    assert.deepEqual(run(window, ['many']), { code: 1, out: '', err: 'error: not a number: many\n' });
    if (process.platform === 'linux') {
      const { DISPLAY, WAYLAND_DISPLAY, ...env } = process.env;
      const r = spawnSync(window, [], { env, encoding: 'utf8' });
      assert.equal(r.status, 1);
      assert.match(r.stderr, /^error: cannot open a window: (there is no screen here|it needs the library libX11)/);
    }
  },

  'a program cannot make itself a capability'() {
    const holes = {
      'its default value': 'fn f() u64 { let r = Rng::default(); ret r.next_u64(); }',
      'the default of an option': 'fn f() u64 { let o: Rng? = None; ret o.unwrap_or_default().next_u64(); }',
      'the default of a type parameter': 'fn d[T: Default]() T { ret T::default(); }\nfn f() u64 { let r: Rng = d(); ret r.next_u64(); }',
      'its name': 'fn f() bool { let files = Fs; ret files.exists("x"); }',
      'a value without fields': 'fn f() bool { ret Fs {}.exists("x"); }',
      'a parameter that does not say `cap`': 'fn f(files: Fs) bool { ret files.exists("x"); }',
      'the one of a test': 'fn f() bool { ret dst_fs().exists("x"); }',
      'the one of a test, in a constant': 'const F: bool = dst_fs().exists("x");',
      'the library of Rust': 'fn f() bool { ret std::fs::read("x").is_ok(); }',
      'what the compiler puts beside the program': 'fn f() bool { ret __smp_disk_file("x"); }',
      'the network, by its name': 'fn f() bool { ret Net.get("http://a.test/").is_ok(); }',
      'the network of a test': 'fn f() bool { ret dst_net().get("http://a.test/").is_ok(); }',
      'other programs, by their name': 'fn f() bool { ret Exec.run("a", []).is_ok(); }',
      'other programs, of a test': 'fn f() bool { ret dst_exec().run("a", []).is_ok(); }',
      'a window, by its name': 'fn f() bool { ret Screen.open("a", 10, 10).is_ok(); }',
      'the screen of a test': 'fn f() bool { ret dst_screen().open("a", 10, 10).is_ok(); }',
      'the library of Rust, for programs': 'fn f() bool { ret std::process::Command::new("a").status().is_ok(); }',
    };
    for (const [what, text] of Object.entries(holes)) {
      const said = refused(written('hole', `mod hole;\n${text}\n`, '[package]\nname = "hole"\n[caps]\nallow = ["Clock"]\n'));
      assert.match(said, /CAP004|TYP013|CMP001|NAM00/, `${what}: ${said}`);
    }
    // What a package may do is in its manifest, whatever the file says.
    for (const use of ['files: Fs) bool { ret files.exists("x"); }', 'net: Net) bool { ret net.get("x").is_ok(); }', 'exec: Exec) bool { ret exec.run("x", []).is_ok(); }', 'screen: Screen) bool { ret screen.open("x", 9, 9).is_ok(); }']) {
      const said = refused(written('hole', `mod hole;\nfn f(cap ${use}\n`, '[package]\nname = "hole"\n[caps]\nallow = ["Clock"]\n'));
      assert.match(said, /CAP003/);
    }
  },
};

const only = process.argv[2];
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
  if (only && !name.includes(only)) continue;
  try {
    await test();
    console.log(`ok   ${name}`);
  } catch (e) {
    failed++;
    console.log(`FAIL ${name}\n${e.message}`);
  }
}
fs.rmSync(tmp, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
