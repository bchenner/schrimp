// Which SIMD128 instructions does a function of a .wasm file use? Decodes the code section, with the
// opcode numbers of the WebAssembly SIMD specification (BinarySIMD.md).

const NAMES = {};
const table = (first, names) => names.split(' ').forEach((n, i) => { if (n !== '-') NAMES[first + i] = n; });
table(0x00, 'v128.load v128.load8x8_s v128.load8x8_u v128.load16x4_s v128.load16x4_u v128.load32x2_s v128.load32x2_u v128.load8_splat v128.load16_splat v128.load32_splat v128.load64_splat v128.store v128.const i8x16.shuffle i8x16.swizzle');
table(0x0f, 'i8x16.splat i16x8.splat i32x4.splat i64x2.splat f32x4.splat f64x2.splat');
table(0x15, 'i8x16.extract_lane_s i8x16.extract_lane_u i8x16.replace_lane i16x8.extract_lane_s i16x8.extract_lane_u i16x8.replace_lane i32x4.extract_lane i32x4.replace_lane i64x2.extract_lane i64x2.replace_lane f32x4.extract_lane f32x4.replace_lane f64x2.extract_lane f64x2.replace_lane');
['i8x16', 'i16x8', 'i32x4'].forEach((t, i) => table(0x23 + 10 * i, 'eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u'.split(' ').map((o) => `${t}.${o}`).join(' ')));
['f32x4', 'f64x2'].forEach((t, i) => table(0x41 + 6 * i, 'eq ne lt gt le ge'.split(' ').map((o) => `${t}.${o}`).join(' ')));
table(0x4d, 'v128.not v128.and v128.andnot v128.or v128.xor v128.bitselect v128.any_true');
table(0x5e, 'f32x4.demote_f64x2_zero f64x2.promote_low_f32x4');
['i8x16', 'i16x8', 'i32x4', 'i64x2'].forEach((t, i) => {
  const at = 0x60 + 0x20 * i;
  table(at, `${t}.abs ${t}.neg - ${t}.all_true ${t}.bitmask`);
  table(at + 0x0b, `${t}.shl ${t}.shr_s ${t}.shr_u ${t}.add - - ${t}.sub`);
  if (i < 2) for (const [k, o] of [[0x0f, 'add'], [0x12, 'sub']]) table(at + k, `${t}.${o}_sat_s ${t}.${o}_sat_u`);
  if (i < 3) table(at + 0x16, `${t}.min_s ${t}.min_u ${t}.max_s ${t}.max_u`);
  if (i > 0) table(at + 0x15, `${t}.mul`);
});
table(0x65, 'i8x16.narrow_i16x8_s i8x16.narrow_i16x8_u f32x4.ceil f32x4.floor f32x4.trunc f32x4.nearest');
table(0x74, 'f64x2.ceil f64x2.floor');
table(0x7a, 'f64x2.trunc i8x16.avgr_u i16x8.extadd_pairwise_i8x16_s i16x8.extadd_pairwise_i8x16_u i32x4.extadd_pairwise_i16x8_s i32x4.extadd_pairwise_i16x8_u');
table(0x85, 'i16x8.narrow_i32x4_s i16x8.narrow_i32x4_u i16x8.extend_low_i8x16_s i16x8.extend_high_i8x16_s i16x8.extend_low_i8x16_u i16x8.extend_high_i8x16_u');
table(0x94, 'f64x2.nearest');
table(0xa7, 'i32x4.extend_low_i16x8_s i32x4.extend_high_i16x8_s i32x4.extend_low_i16x8_u i32x4.extend_high_i16x8_u');
table(0xba, 'i32x4.dot_i16x8_s');
['f32x4', 'f64x2'].forEach((t, i) => table(0xe0 + 12 * i, 'abs neg - sqrt add sub mul div min max pmin pmax'.split(' ').map((o) => (o === '-' ? o : `${t}.${o}`)).join(' ')));
table(0xf8, 'i32x4.trunc_sat_f32x4_s i32x4.trunc_sat_f32x4_u f32x4.convert_i32x4_s f32x4.convert_i32x4_u i32x4.trunc_sat_f64x2_s_zero i32x4.trunc_sat_f64x2_u_zero f64x2.convert_low_i32x4_s f64x2.convert_low_i32x4_u');

/** For every exported function: the SIMD instructions (and `memory.copy`) in it and in the functions it calls, and whether its
 * own body is `straight`: no branch, no call, no trap. */
export function simdInstructions(bytes) {
  let at = 8;
  const u8 = () => bytes[at++];
  const leb = () => { let r = 0n; let s = 0n; for (;;) { const b = BigInt(u8()); r |= (b & 127n) << s; s += 7n; if (!(b & 128n)) return Number(r); } };
  const vec = (f) => Array.from({ length: leb() }, f);
  const sections = new Map();
  while (at < bytes.length) { const id = u8(); const size = leb(); sections.set(id, at); at += size; }

  let imported = 0;
  if (sections.has(2)) {
    at = sections.get(2);
    vec(() => {
      for (let k = 0; k < 2; k++) { const n = leb(); at += n; }
      const kind = u8();
      if (kind === 0) { imported++; leb(); } else throw new Error(`import kind ${kind} is not expected here`);
    });
  }
  const exports = new Map();
  at = sections.get(7);
  vec(() => { const n = leb(); const name = Buffer.from(bytes.subarray(at, at + n)).toString(); at += n; const kind = u8(); const index = leb(); if (kind === 0) exports.set(name, index); });

  const fns = [];
  at = sections.get(10);
  vec(() => {
    const end = leb() + at;
    const fn = { simd: new Set(), calls: new Set(), straight: true };
    vec(() => { leb(); u8(); });
    const memarg = () => { if (leb() & 64) leb(); leb(); };
    while (at < end) {
      const op = u8();
      if (op === 0x00 || op === 0x04 || (op >= 0x0c && op <= 0x11)) fn.straight = false;
      if (op >= 0x02 && op <= 0x04) leb();
      else if (op === 0x0c || op === 0x0d || op === 0xd2) leb();
      else if (op === 0x0e) { vec(leb); leb(); }
      else if (op === 0x10) fn.calls.add(leb());
      else if (op === 0x11) { leb(); leb(); }
      else if (op === 0x1c) vec(u8);
      else if (op >= 0x20 && op <= 0x26) leb();
      else if (op >= 0x28 && op <= 0x3e) memarg();
      else if (op === 0x3f || op === 0x40 || op === 0x41 || op === 0x42 || op === 0xd0) leb();
      else if (op === 0x43) at += 4;
      else if (op === 0x44) at += 8;
      else if (op === 0xfc) { const sub = leb(); if (sub === 10) fn.simd.add('memory.copy'); for (let k = [8, 10, 12, 14].includes(sub) ? 2 : sub < 8 ? 0 : 1; k > 0; k--) leb(); }
      else if (op === 0xfd) {
        const sub = leb();
        if (sub <= 0x0b || sub === 0x5c || sub === 0x5d) memarg();
        else if (sub === 0x0c || sub === 0x0d) at += 16;
        else if (sub >= 0x15 && sub <= 0x22) at += 1;
        else if (sub >= 0x54 && sub <= 0x5b) { memarg(); at += 1; }
        fn.simd.add(NAMES[sub] ?? `0xfd 0x${sub.toString(16)}`);
      } else if (op > 0xd2 || (op >= 0xc5 && op < 0xd0)) throw new Error(`unknown opcode 0x${op.toString(16)} at ${at - 1}`);
    }
    if (at !== end) throw new Error(`a function body ends at ${at}, not at ${end}`);
    fns.push(fn);
  });

  return new Map([...exports].map(([name, index]) => {
    const seen = new Set();
    const visit = (i) => { if (i < imported || seen.has(i)) return; seen.add(i); fns[i - imported].calls.forEach(visit); };
    visit(index);
    return [name, { fns: seen, straight: !!fns[index - imported]?.straight, simd: (skip = new Set()) => new Set([...seen].filter((i) => !skip.has(i)).flatMap((i) => [...fns[i - imported].simd])) }];
  }));
}
