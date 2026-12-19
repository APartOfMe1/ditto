// Small drawing helpers shared by the Library page and the quick-search popup.

import { h } from './dom.js';

export function fmtLen(ms) {
  return ms >= 10000 ? `${Math.round(ms / 1000)}s` : `${(ms / 1000).toFixed(2)}s`;
}

/** Waveform bars as one SVG path. */
export function wave(peaks, { w = 120, h: hh = 24, color = 'currentColor' } = {}) {
  const n = peaks.length || 1;
  const bw = w / n;
  let d = '';
  peaks.forEach((p, i) => {
    const bh = Math.max(1.5, (p / 255) * hh);
    d += `M${(i * bw + bw / 2).toFixed(1)} ${((hh - bh) / 2).toFixed(1)}v${bh.toFixed(1)}`;
  });
  return h('span.wave', { html: `<svg width="${w}" height="${hh}" viewBox="0 0 ${w} ${hh}" aria-hidden="true"><path d="${d}" stroke="${color}" stroke-width="${Math.max(1, bw * 0.55).toFixed(1)}" stroke-linecap="round"/></svg>` });
}
