// Takes the tests out of a generated Rust module, to measure what they cost. Not for anything else: the
// result has undefined behaviour where the program would have trapped.

function closing(text, open) {
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    if ('([{'.includes(text[i])) depth++;
    else if (')]}'.includes(text[i]) && --depth === 0) return i;
  }
  throw new Error('no closing bracket');
}

/// `what` is 'overflow', or 'all' for bounds tests too.
export function stripChecks(text, what) {
  let count = 0;
  text = text.replace(/\/\* @smp-witness.*?\*\//g, '').replace(/__smp_(add|sub|mul|neg)_ok\(&a(, &b)?\); /g, () => { count++; return ''; });
  // A program without whole numbers has no such test.
  if (!count && /fn __smp_(add|sub|mul|neg)\b/.test(text)) throw new Error('no overflow tests in the runtime: have they changed their names?');
  if (what !== 'all') return text;
  const access = /(?<![\w.#!&\]])((?:&mut )?)([A-Za-z_]\w*(?:\.\w+)*)\[/g;
  const strip = (part) => {
    let out = '';
    let i = 0;
    for (;;) {
      access.lastIndex = i;
      const m = access.exec(part);
      if (!m) return out + part.slice(i);
      const start = m.index + m[0].length;
      const end = closing(part, start - 1);
      const index = part.slice(start, end);
      if (!/as usize$|^__smp_usize\(|^__i$/.test(index) || /^(vec|mut)$/.test(m[2])) { out += part.slice(i, start); i = start; continue; }
      const written = m[1] || /^ ?(=[^=]|[-+*/%&|^]=|<<=|>>=)/.test(part.slice(end + 1, end + 6));
      const place = `${m[2]}.${written ? 'ixm' : 'ix'}(${strip(index)})`;
      out += part.slice(i, m.index) + (m[1] ? `&mut (*${place})` : written ? `*${place}` : place);
      i = end + 1;
    }
  };
  const [head, tail] = text.split('pub mod smp_user {');
  return `${head}pub mod smp_user {
    trait SmpIx { type T; fn ix(&self, i: usize) -> Self::T; fn ixm(&mut self, i: usize) -> &mut Self::T; }
    impl<T: Copy> SmpIx for [T] { type T = T;
        #[inline(always)] fn ix(&self, i: usize) -> T { unsafe { *self.as_ptr().add(i) } }
        #[inline(always)] fn ixm(&mut self, i: usize) -> &mut T { unsafe { &mut *self.as_mut_ptr().add(i) } }
    }
${strip(tail)}`;
}
