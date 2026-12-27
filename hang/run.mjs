import { spawnSync } from 'node:child_process';
const [program, seconds] = [process.argv[2], Number(process.argv[3])];
const texts = Array.from({ length: 2000 }, (_, i) => `v{"a":[${i},2.5,"abc"],"b":{"c":null,"name":"text ${i}"},"list":[1,2,3,4,5,6,7,8]}`);
const input = texts.join('\0');
let [runs, hung, slowest] = [0, 0, 0];
for (const end = Date.now() + seconds * 1000; Date.now() < end; runs++) {
  const since = Date.now();
  const r = spawnSync(program, [], { input, encoding: 'utf8', timeout: 20_000, maxBuffer: 1 << 28 });
  const ms = Date.now() - since;
  if (r.error || r.status !== 0) { hung++; console.log(`run ${runs}: ${r.error?.code ?? r.status} after ${ms} ms, ${r.stdout?.length} characters came back`); }
  else slowest = Math.max(slowest, ms);
}
console.log(`NODE ${program}: ${runs} runs, ${hung} hung, slowest other run ${slowest} ms, input ${input.length}`);
