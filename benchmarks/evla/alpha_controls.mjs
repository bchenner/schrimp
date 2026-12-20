// Bijective Mechanical Alpha-Renamed Controls (`Rust-Alpha` & `CUDA-Alpha`)
// Separates pretraining syntax memorization from intrinsic language ergonomics (Track 14 §10.2)

const RUST_MAP = [
  ['fn', 'defn'],
  ['let', 'val'],
  ['mut', 'rw'],
  ['struct', 'rec'],
  ['enum', 'sumt'],
  ['match', 'case'],
  ['impl', 'bind'],
  ['pub', 'exp'],
  ['return', 'give'],
  ['Vec', 'Buf'],
  ['Option', 'Opt'],
  ['Result', 'Res'],
  ['while', 'loopif'],
  ['for', 'each'],
];

const CUDA_MAP = [
  ['__global__', '@kern'],
  ['__device__', '@devfn'],
  ['__shared__', '@tilemem'],
  ['__syncthreads', 'barrier_wg'],
  ['threadIdx', 'tid_loc'],
  ['blockIdx', 'bid_grp'],
  ['blockDim', 'bdim_grp'],
  ['gridDim', 'gdim_grp'],
];

function applyBijection(src, pairs, reverse = false) {
  let out = src;
  for (const [a, b] of pairs) {
    const from = reverse ? b : a;
    const to = reverse ? a : b;
    const esc = from.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = /^[@]/.test(from)
      ? new RegExp(`${esc}(?![A-Za-z0-9_])`, 'g')
      : new RegExp(`(?<![A-Za-z0-9_@])${esc}(?![A-Za-z0-9_])`, 'g');
    out = out.replace(re, to);
  }
  return out;
}

export function toRustAlpha(rustSrc) {
  return applyBijection(rustSrc, RUST_MAP, false);
}

export function fromRustAlpha(alphaSrc) {
  return applyBijection(alphaSrc, RUST_MAP, true);
}

export function toCudaAlpha(cudaSrc) {
  return applyBijection(cudaSrc, CUDA_MAP, false);
}

export function fromCudaAlpha(alphaSrc) {
  return applyBijection(alphaSrc, CUDA_MAP, true);
}

// BPE-equivalent token estimator matching `schrimp query tokens`
export function estimateBpeTokens(src) {
  let count = 0;
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (/\s/.test(c)) {
      if (c === '\n') count += 1;
      i++;
      continue;
    }
    if (/[A-Za-z_]/.test(c)) {
      let j = i;
      while (j < src.length && /[A-Za-z0-9_]/.test(src[j])) j++;
      count += Math.ceil((j - i) / 5);
      i = j;
      continue;
    }
    if (/[0-9]/.test(c)) {
      let j = i;
      while (j < src.length && /[0-9.xXa-fA-F_]/.test(src[j])) j++;
      count += Math.ceil((j - i) / 3);
      i = j;
      continue;
    }
    count += 1;
    i++;
  }
  return count;
}

// Unbiased log-space pass@k estimator: 1 - C(n-c, k) / C(n, k)
export function passAtK(n, c, k) {
  if (n < k || k <= 0) return 0;
  if (n - c < k) return 1.0;
  let logRatio = 0;
  for (let i = 0; i < k; i++) {
    logRatio += Math.log(n - c - i) - Math.log(n - i);
  }
  return 1.0 - Math.exp(logRatio);
}
