// Whole programs with real files, arguments, input and exit codes.
//
// usage: node scripts/test-programs.mjs [part of a name]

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
    const r = runSmp(['build', path.join(ROOT, file), '-o', out, ...args]);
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
    };
    for (const [what, text] of Object.entries(holes)) {
      const said = refused(written('hole', `mod hole;\n${text}\n`, '[package]\nname = "hole"\n[caps]\nallow = ["Clock"]\n'));
      assert.match(said, /CAP004|TYP013|CMP001|NAM00/, `${what}: ${said}`);
    }
    // What a package may do is in its manifest, whatever the file says.
    const said = refused(written('hole', 'mod hole;\nfn f(cap files: Fs) bool { ret files.exists("x"); }\n', '[package]\nname = "hole"\n[caps]\nallow = ["Clock"]\n'));
    assert.match(said, /CAP003/);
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
