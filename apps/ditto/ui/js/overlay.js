// Quick-search popup: opened by a hotkey over games.
// Type to find a clip, Enter plays it to the mic, Shift+Enter queues it, and
// a typed sentence can be played word by word. Also used to name a fresh
// recording ("title" mode).

import { t } from './i18n.js';
import * as api from './api.js';
import { h, clear, svg, icons, debounce } from './dom.js';
import { wave, fmtLen } from './wave.js';

const lib = (cmd, args) => api.module('library', cmd, args);
const win = window.__TAURI__?.window.getCurrentWindow();
const root = document.getElementById('ov');
let mode = { mode: 'search' };
let items = [];
let sentence = null;
let cursor = 0;
let queue = [];

function hide() {
  queue = [];
  if (win) win.hide();
}

async function playQueueOr(entry) {
  try {
    if (queue.length) {
      const ids = [...queue.map((c) => c.id), ...(entry?.clip ? [entry.clip.id] : [])];
      await lib('play_sequence', { ids });
    } else if (entry?.sentence) {
      await lib('play_sequence', { ids: entry.sentence.pieces.filter((p) => p.clip).map((p) => p.clip.id) });
    } else if (entry?.clip) {
      await lib('play', { id: entry.clip.id });
    }
  } catch (e) {
    console.error(e);
  }
  hide();
}

function entries() {
  const list = items.map((clip) => ({ clip }));
  const words = sentence?.pieces ?? [];
  if (words.length > 1 && words.some((p) => p.clip)) list.unshift({ sentence });
  return list.slice(0, 7);
}

function renderSearch() {
  const input = h('input', { placeholder: t('overlay.find_clip_or_type_sentence'), 'aria-label': t('common.search_clips'), autofocus: true });
  const list = h('div.ov-list');
  const queueBox = h('div.ov-queue');
  const draw = () => {
    clear(list);
    const es = entries();
    cursor = Math.min(cursor, Math.max(0, es.length - 1));
    es.forEach((e, i) => {
      const row = h('div.ov-row', { class: i === cursor ? 'on' : '', onMousemove: () => { if (cursor !== i) { cursor = i; draw(); } }, onClick: () => playQueueOr(e) });
      if (e.sentence) {
        row.append(h('span.say', t('overlay.say')), h('span.t', e.sentence.pieces.map((p) => (p.clip ? h('span', `${p.text} `) : h('span.miss', `${p.text} `)))));
      } else {
        row.append(svg(icons.play, 12), h('span.t', e.clip.title), wave(e.clip.peaks, { w: 90, h: 18, color: i === cursor ? 'var(--accent)' : 'var(--text-3)' }), h('span.mono.muted', fmtLen(e.clip.ms)));
      }
      list.append(row);
    });
    if (!es.length) list.append(h('div.ov-row', h('span.muted', input.value ? t('overlay.no_clips_match') : t('overlay.start_typing'))));
    clear(queueBox);
    queue.forEach((c) => queueBox.append(h('span.chip', c.title)));
  };
  const update = debounce(async () => {
    const q = input.value.trim();
    if (!q) {
      items = (await lib('list', { sort: 'plays', limit: 7 })).items;
      sentence = null;
    } else {
      const [r, s] = await Promise.all([lib('list', { query: q, limit: 7 }), q.includes(' ') ? lib('sentence', { text: q }) : null]);
      items = r.items;
      sentence = s;
    }
    cursor = 0;
    draw();
  }, 40);
  input.addEventListener('input', update);
  input.addEventListener('keydown', (e) => {
    const es = entries();
    if (e.key === 'ArrowDown') { e.preventDefault(); cursor = Math.min(es.length - 1, cursor + 1); draw(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); cursor = Math.max(0, cursor - 1); draw(); }
    else if (e.key === 'Escape') { e.preventDefault(); hide(); }
    else if (e.key === 'Enter') {
      e.preventDefault();
      const entry = es[cursor];
      if (e.shiftKey && entry?.clip) {
        queue.push(entry.clip);
        input.value = '';
        update();
      } else {
        playQueueOr(entry);
      }
    }
  });
  clear(root).append(
    h('div.ov-head', svg(icons.search, 22), input),
    queueBox,
    list,
    h('div.ov-foot', h('span', h('b', 'Enter'), ` ${t('overlay.play_to_mic')}`), h('span', h('b', t('overlay.shift_enter')), ` ${t('overlay.queue')}`), h('span', h('b', 'Esc'), ` ${t('overlay.close')}`)),
  );
  update();
  setTimeout(() => input.focus(), 30);
}

async function renderTitle(id) {
  let clip;
  try {
    clip = await lib('get', { id });
  } catch {
    return hide();
  }
  const input = h('input.input', { placeholder: t('overlay.what_did_you_say'), 'aria-label': t('common.clip_title') });
  const save = async () => {
    if (input.value.trim()) await lib('update', { id, title: input.value.trim() });
    hide();
  };
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); save(); }
    if (e.key === 'Escape') { e.preventDefault(); hide(); }
    if (e.key === ' ' && e.ctrlKey) { e.preventDefault(); lib('preview', { id }); }
  });
  clear(root).append(
    h('div.ov-title',
      h('span.label', t('overlay.name_your_new_clip')),
      h('div.row', { style: { gap: '12px' } }, h('button.play-btn', { type: 'button', 'aria-label': t('overlay.listen'), onClick: () => lib('preview', { id }) }, svg(icons.play, 12)), wave(clip.peaks, { w: 420, h: 34, color: 'var(--accent)' }), h('span.mono.muted', fmtLen(clip.ms))),
      input,
      h('div.ov-foot', { style: { border: 0, padding: 0 } }, h('span', h('b', 'Enter'), ` ${t('overlay.save')}`), h('span', h('b', t('overlay.ctrl_space')), ` ${t('overlay.listen_hint')}`), h('span', h('b', 'Esc'), ` ${t('overlay.keep_as')} `, clip.title))),
  );
  lib('preview', { id });
  setTimeout(() => input.focus(), 30);
}

function open(payload) {
  mode = payload ?? { mode: 'search' };
  queue = [];
  if (mode.mode === 'title' && mode.clip) renderTitle(mode.clip);
  else renderSearch();
}

window.addEventListener('blur', () => setTimeout(() => { if (!document.hasFocus()) hide(); }, 120));
api.on('overlay:show', open);
try {
  open(JSON.parse(decodeURIComponent(location.hash.slice(1)) || '{}'));
} catch {
  open({ mode: 'search' });
}
