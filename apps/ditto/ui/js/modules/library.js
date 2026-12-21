// Library page: search, clips, clip editor, sentence builder, pads, recording.

import { h, clear, svg, icons, debounce } from '../dom.js';
import { switchEl, segmented, confirmBox, contextMenu, prompt, captureHotkey, hotkeyPicker, dragSource, dropTarget } from '../controls.js';
import { t } from '../i18n.js';
import { ditto, rerender } from '../app.js';
import { wave, fmtLen } from '../wave.js';

const api = ditto.api;
const lib = (cmd, args) => api.module('library', cmd, args);

const ui = {
  query: '',
  filter: 'all',
  tag: null,
  delivery: null,
  sort: 'recent',
  limit: 200,
  selected: null,
  more: false, // the clip editor's extra fields
  cursor: 0,
  sentence: '',
  padPage: 0,
  board: null,
  playing: new Set(),
};
let collections = [];

const FILTERS = [
  ['all', t('library.all_clips')],
  ['word', t('library.words')],
  ['phrase', t('library.phrases')],
  ['sound', t('library.sounds')],
  ['untitled', t('library.needs_title')],
  ['favorites', t('common.favorites')],
];
const DELIVERIES = ['neutral', 'question', 'emphatic', 'whisper', 'shout'];
// What clip kinds and deliveries are called on screen (the values stay in English).
const kindName = (k) => ({ word: t('library.kind_word'), phrase: t('library.kind_phrase'), sound: t('library.kind_sound') })[k] ?? k;
const deliveryName = (d) => ({ neutral: t('library.delivery_neutral'), question: t('library.delivery_question'), emphatic: t('library.delivery_emphatic'), whisper: t('library.delivery_whisper'), shout: t('library.delivery_shout') })[d] ?? d;
const PADS_PER_PAGE = 16;
const PADS_PER_ROW = 4;
const PAD_COLORS = {
  red: () => t('library.color_red'), orange: () => t('library.color_orange'), yellow: () => t('library.color_yellow'), green: () => t('library.color_green'),
  teal: () => t('library.color_teal'), blue: () => t('library.color_blue'), purple: () => t('library.color_purple'), pink: () => t('library.color_pink'),
};

// ---------------------------------------------------------------- recording dialog

/**
 * Records one clip (or a list of words, one after another). Space or the
 * big button starts and stops; Enter saves and moves on.
 */
export function openRecorder({ titles, onDone } = {}) {
  const plain = !titles; // opened from Record, not for one particular clip
  titles ??= [''];
  let index = 0;
  let recording = false;
  let saved = 0;
  const titleIn = h('input.input', { placeholder: t('library.title_e_g_nice_shot'), 'aria-label': t('common.clip_title'), style: { width: '100%', fontSize: '18px', height: '44px' } });
  const timer = h('span.mono', { style: { fontSize: '28px' } }, '0.0 s');
  const meter = h('div.rec-meter', h('span'));
  const btn = h('button.rec-btn', { type: 'button', 'aria-label': t('library.start_recording') }, svg(icons.record, 28));
  const step = h('span.muted', { style: { fontSize: '13px' } });
  const last = h('div.muted', { style: { fontSize: '13px', minHeight: '18px' } });
  const batch = titles.length > 1;

  const show = () => {
    titleIn.value = titles[index] ?? '';
    step.textContent = batch ? t('library.batch_progress', { current: index + 1, total: titles.length }) : '';
    if (!batch) titleIn.focus();
  };

  const toggle = async () => {
    try {
      if (!recording) {
        await lib('record_start', { title: titleIn.value });
        recording = true;
        btn.classList.add('on');
        btn.setAttribute('aria-label', t('library.stop_and_save'));
      } else {
        recording = false;
        btn.classList.remove('on');
        btn.setAttribute('aria-label', t('library.start_recording'));
        const clip = await lib('record_stop');
        saved++;
        lastClip = clip;
        last.textContent = (clip.takes > 1 ? t('library.saved_title_take', { title: clip.title, take: clip.takes }) : t('library.saved_title', { title: clip.title }));
        onDone?.(clip);
        if (batch && index < titles.length - 1) {
          index++;
          show();
        } else if (!batch) {
          titleIn.value = '';
          titleIn.focus();
        } else {
          last.textContent = t('library.done_saved_clips_saved', { saved });
        }
      }
    } catch (e) {
      recording = false;
      btn.classList.remove('on');
      last.textContent = String(e);
    }
  };
  btn.addEventListener('click', toggle);

  // An untitled clip gets its name a moment later: show it when it arrives.
  let lastClip = null;
  const unsubTitle = api.on('library:transcribed', ({ id, title, from }) => {
    if (!lastClip || from !== lastClip.id) return;
    lastClip = { ...lastClip, id, title };
    last.textContent = t('library.saved_title', { title });
  });
  const unsub = api.on('library:rec_level', ({ secs, level }) => {
    timer.textContent = `${secs.toFixed(1)} s`;
    meter.firstChild.style.width = `${Math.min(100, Math.max(0, (20 * Math.log10(level + 1e-6) + 60) / 60) * 100)}%`;
  });

  const dlg = h(
    'dialog.recorder',
    h('h2', batch ? t('library.batch_record') : t('library.record_clip')),
    h('div.col', { style: { gap: '14px' } },
      step,
      titleIn,
      h('div.row', { style: { gap: '18px', alignItems: 'center' } }, btn, h('div.col', { style: { gap: '6px', flex: 1 } }, timer, meter)),
      h('p.muted', { style: { margin: 0, fontSize: '13px' } }, batch ? t('library.space_starts_and_stops_each') : t('library.type_title_optional_then_press')),
      last),
    h('div.row', { style: { justifyContent: 'space-between', marginTop: '14px' } },
      batch ? h('div.row', h('button.btn', { type: 'button', onClick: () => { if (index > 0) { index--; show(); } } }, t('library.back')), h('button.btn', { type: 'button', onClick: () => { if (index < titles.length - 1) { index++; show(); } } }, t('library.skip'))) : plain ? h('button.btn', { type: 'button', onClick: () => { dlg.close(); openBatch(); } }, t('library.record_a_list')) : h('span'),
      h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.close'))),
  );
  dlg.addEventListener('keydown', (e) => {
    if (e.code === 'Space' && (e.target !== titleIn || batch)) {
      e.preventDefault();
      toggle();
    } else if (e.code === 'Space' && e.target === titleIn && e.ctrlKey) {
      e.preventDefault();
      toggle();
    } else if (e.key === 'Enter' && e.target === titleIn) {
      e.preventDefault();
      toggle();
    }
  });
  dlg.addEventListener('close', async () => {
    unsub();
    unsubTitle();
    if (recording) await lib('record_cancel');
    dlg.remove();
    ditto.refresh().then(rerender);
  });
  document.body.append(dlg);
  dlg.showModal();
  show();
}

function openBatch() {
  const area = h('textarea.input', { rows: 10, placeholder: t('library.one_word_or_phrase_per'), style: { width: '100%' }, 'aria-label': t('library.words_to_record') });
  const dlg = h('dialog',
    h('h2', t('library.batch_record')),
    h('p.muted', { style: { marginTop: 0 } }, t('library.type_words_you_want_then')),
    area,
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '12px' } },
      h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.cancel')),
      h('button.btn.primary', { type: 'button', onClick: () => {
        const titles = area.value.split('\n').map((s) => s.trim()).filter(Boolean);
        dlg.close();
        if (titles.length) openRecorder({ titles });
      } }, t('library.start'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
  area.focus();
}

// ---------------------------------------------------------------- page

let els = {};
let facets = null;
let results = { total: 0, items: [] };

async function loadFacets() {
  [facets, collections] = await Promise.all([lib('facets'), lib('collections')]);
  collections ??= [];
  if (!collections.some((k) => k.id === ui.board)) ui.board = collections[0]?.id ?? null;
  if (ui.filter.startsWith('col:') && !collections.some((k) => `col:${k.id}` === ui.filter)) ui.filter = 'all';
}

/** Reloads everything the page shows from the library (after any change). */
async function refreshAll() {
  if (!els.tbody?.isConnected) return;
  await loadFacets();
  const side = sidebar();
  els.side.replaceWith(side);
  els.side = side;
  const pads = await padsCard();
  els.pads.replaceWith(pads);
  els.pads = pads;
  await search();
}

const viewedCollection = () => (ui.filter.startsWith('col:') ? ui.filter.slice(4) : null);
ditto.libraryCollection = () => (ditto.currentPage === 'library' ? viewedCollection() : null);

/** Opens a section of the library (closes the clip being edited). */
function show(filter) {
  ui.filter = filter;
  ui.cursor = 0;
  ui.selected = null;
  rerender();
}

const addToCollection = async (k, clipId) => {
  await lib('collection_add', { id: k.id, clips: [clipId] });
  ditto.toast(t('library.added_to_name', { name: k.name }));
  refreshAll();
};

async function newCollection() {
  const name = await prompt(t('library.name_collection'), '', t('library.raid_night_stream_friends'));
  if (!name) return null;
  try {
    const k = await lib('collection_create', { name });
    ui.board = k.id;
    ui.filter = `col:${k.id}`;
    ui.cursor = 0;
    rerender();
    return k;
  } catch (e) {
    ditto.toast(String(e));
    return null;
  }
}

function collectionMenu(e, k) {
  contextMenu(e, [
    { label: t('common.rename'), onClick: async () => { const n = await prompt(t('library.rename_collection'), k.name); if (n) { await lib('collection_rename', { id: k.id, name: n }); refreshAll(); } } },
    { label: t('library.show_its_pads'), onClick: () => { ui.board = k.id; ui.padPage = 0; refreshAll(); } },
    null,
    { label: t('library.delete_collection'), danger: true, onClick: async () => { if (await confirmBox(t('library.delete_name_confirm', { name: k.name }), t('library.its_clips_stay_in_your'))) { await lib('collection_delete', { id: k.id }); refreshAll(); } } },
  ]);
}

async function search() {
  results = await lib('list', { query: ui.query, filter: ui.filter, tag: ui.tag, delivery: ui.delivery, sort: ui.sort, limit: ui.limit });
  ui.cursor = Math.min(ui.cursor, Math.max(0, results.items.length - 1));
  drawTable();
}

function sidebar() {
  const f = facets?.filters ?? {};
  const item = (active, label, n, onClick) => h('button.side-item', { type: 'button', 'aria-current': active ? 'true' : null, onClick }, h('span', label), n != null ? h('span.mono.muted', n.toLocaleString()) : null);
  return h('aside.lib-side',
    h('span.label', t('library.browse')),
    FILTERS.map(([id, name]) => (id === 'untitled' && !f.untitled) ? null : item(ui.filter === id, name, f[id] ?? 0, () => show(id))),
    h('div.row', { style: { justifyContent: 'space-between', marginTop: '18px' } },
      h('span.label', t('library.collections')),
      h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('library.new_collection'), title: t('library.new_collection'), onClick: newCollection }, svg(icons.plus, 12))),
    collections.length
      ? collections.map((k) => {
          const b = item(ui.filter === `col:${k.id}`, k.name, k.count, () => { ui.board = k.id; ui.padPage = 0; show(`col:${k.id}`); });
          b.addEventListener('contextmenu', (e) => collectionMenu(e, k));
          // Drop clips from the list onto a collection to add them.
          return dropTarget(b, (it) => it?.clip && addToCollection(k, it.clip));
        })
      : h('span.muted', { style: { fontSize: '12px', padding: '4px 10px' } }, t('library.group_clips_into_soundboards_one')),
    facets?.tags.length ? h('span.label', { style: { marginTop: '18px' } }, t('library.tags')) : null,
    facets?.tags.length ? h('div.row.wrap', { style: { gap: '6px' } }, facets.tags.slice(0, 30).map(([tag, n]) => h('button.chip', { type: 'button', 'aria-pressed': String(ui.tag === tag), title: t('library.count_clips', { count: n }), onClick: () => { ui.tag = ui.tag === tag ? null : tag; rerender(); } }, tag))) : null,
    facets?.deliveries.length ? h('span.label', { style: { marginTop: '18px' } }, t('library.delivery')) : null,
    facets?.deliveries.length ? h('div.row.wrap', { style: { gap: '6px' } }, facets.deliveries.map(([d]) => h('button.chip', { type: 'button', 'aria-pressed': String(ui.delivery === d), onClick: () => { ui.delivery = ui.delivery === d ? null : d; rerender(); } }, deliveryName(d)))) : null,
    h('div.lib-stats.mono.muted', t('library.library_totals', { takes: facets?.takes ?? 0, minutes: Math.round((facets?.ms ?? 0) / 60000) })),
  );
}

/**
 * Redraws the list. The open clip's editor is a row under its clip, and stays
 * in the document throughout, so typing in it survives a redraw. `follow`
 * scrolls to the cursor: only for arrow keys, or the page would jump whenever
 * a clip starts or stops.
 */
function drawTable({ follow = false } = {}) {
  const body = els.tbody;
  for (const tr of [...body.children]) if (tr !== els.editorRow) tr.remove();
  const rows = [];
  els.count.textContent = (ui.query ? t('library.count_matches', { count: results.total }) : t('library.count_clips', { count: results.total }));
  if (!results.items.length) {
    rows.push(h('tr', h('td.empty-cell', { colSpan: 7 }, ui.query ? h('span', t('library.nothing_matches'), ui.query, '”. ', h('button.link', { type: 'button', onClick: () => openRecorder({ titles: [ui.query] }) }, t('library.record_it_now'))) : t('library.no_clips_yet_press_record'))));
    placeRows(rows);
    return;
  }
  results.items.forEach((c, i) => {
    const playing = ui.playing.has(c.id) || c.playing;
    const key = ditto.hotkeyFor(`library.play.${c.id}`);
    const tr = h('tr', {
      'data-clip': c.id,
      class: [i === ui.cursor ? 'cursor' : '', ui.selected === c.id ? 'selected' : '', playing ? 'playing' : ''].join(' '),
      onClick: (e) => {
        ui.cursor = i;
        // Clicking the open clip closes it. A double-click's second click never does.
        if (ui.selected === c.id && els.shown === c.id) {
          if (e.detail > 1) return;
          ui.selected = null;
          drawEditor();
          return;
        }
        ui.selected = c.id;
        drawTable();
        openEditorSoon();
      },
      onDblclick: () => play(c),
      onContextmenu: (e) => {
        ui.cursor = i;
        ui.selected = c.id;
        drawTable();
        drawEditor({ reveal: true });
        contextMenu(e, [
          { label: t('library.play_to_mic'), onClick: () => play(c) },
          { label: t('library.preview_only_me'), onClick: () => play(c, true) },
          { label: t('library.add_to_sentence'), onClick: () => addToSentence(c) },
          null,
          { label: t('library.record_another_take'), onClick: () => openRecorder({ titles: [c.needs_title ? '' : c.title], onDone: () => drawEditor() }) },
          { label: c.favorite ? t('common.remove_from_favorites') : t('common.add_to_favorites'), onClick: async () => { await lib('update', { id: c.id, favorite: !c.favorite }); search(); } },
          ...clipCollectionItems(c),
          null,
          { label: t('library.delete_clip'), danger: true, onClick: async () => { if (await confirmBox(t('library.delete_title_confirm', { title: c.title }), t('library.delete_takes_note', { count: c.takes }))) { await lib('delete', { id: c.id }); ui.selected = null; drawEditor(); refreshAll(); } } },
        ]);
      },
    },
      h('td', h('button.play-btn', { type: 'button', 'aria-label': t('library.play_title', { title: c.title }), onClick: (e) => { e.stopPropagation(); playing ? lib('stop') : play(c); } }, svg(playing ? icons.stop : icons.play, 14))),
      h('td.title-cell', h('span.clip-title', { class: c.needs_title ? 'untitled' : '' }, c.title, c.favorite ? h('span.fav', '★') : null), h('span.muted.clip-sub', [kindName(c.kind), ...c.tags, c.delivery && deliveryName(c.delivery)].filter(Boolean).join(' · '))),
      h('td', wave(c.peaks, { color: playing ? 'var(--accent)' : 'var(--text-3)' })),
      h('td.mono.muted', c.takes > 1 ? t('library.count_takes', { count: c.takes }) : '1'),
      h('td', c.trigger ? h('span.trigger', `“${c.trigger}”`) : null),
      h('td', key ? h('span.keycap', key) : null),
      h('td.mono.muted', fmtLen(c.ms)),
    );
    rows.push(dragSource(tr, () => ({ label: c.title, clip: c.id })));
  });
  if (results.total > results.items.length) {
    rows.push(h('tr', h('td', { colSpan: 7, style: { textAlign: 'center', padding: '12px' } }, h('button.btn', { type: 'button', onClick: () => { ui.limit += 300; search(); } }, t('library.show_more', { count: results.total - results.items.length })))));
  }
  placeRows(rows);
  if (follow) body.querySelector('tr.cursor')?.scrollIntoView({ block: 'nearest' });
}

/** Puts rows around the open editor: under its clip, or last if a search hides that clip. */
function placeRows(rows) {
  if (!els.shown) {
    els.editorRow.remove();
    els.tbody.append(...rows);
    return;
  }
  if (els.editorRow.parentElement !== els.tbody) els.tbody.append(els.editorRow);
  const at = rows.findIndex((tr) => tr.dataset.clip === els.shown);
  const above = at < 0 ? rows.length : at + 1;
  els.editorRow.before(...rows.slice(0, above));
  els.tbody.append(...rows.slice(above));
}

const clipRow = (id) => els.tbody.querySelector(`tr[data-clip="${CSS.escape(id)}"]`);

/** Scrolls just enough to show the open editor, keeping its clip in view. */
function revealEditor() {
  const page = els.editorRow.closest('.page-body');
  if (!page) return;
  const view = page.getBoundingClientRect();
  const pad = parseFloat(getComputedStyle(page).paddingBottom);
  const box = els.editorRow.getBoundingClientRect();
  const top = (clipRow(els.shown) ?? els.editorRow).getBoundingClientRect().top - view.top - 8;
  const by = top < 0 ? top : Math.min(box.bottom - view.bottom + pad, top);
  if (top < 0 || by > 0) page.scrollBy({ top: by, behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
}

/** Right-click items for putting a clip in collections and on pads. */
function clipCollectionItems(c) {
  const board = collections.find((k) => k.id === ui.board);
  const viewing = collections.find((k) => `col:${k.id}` === ui.filter);
  const items = [];
  if (board) {
    const pad = padClips.find((p) => p.id === c.id)?.pad;
    items.push(pad
      ? { label: t('library.take_off_its_pad_in', { name: board.name }), onClick: async () => { await lib('set_pad', { id: board.id, pad }); refreshAll(); } }
      : { label: t('library.put_on_pad_in_name', { name: board.name }), onClick: async () => { await lib('set_pad', { id: board.id, pad: nextFreePad(), clip: c.id }); refreshAll(); } });
  }
  for (const k of collections) {
    if (!c.collections?.includes(k.id)) items.push({ label: t('library.add_to_name', { name: k.name }), onClick: async () => { await lib('collection_add', { id: k.id, clips: [c.id] }); ditto.toast(t('library.added_to_name', { name: k.name })); refreshAll(); } });
  }
  if (viewing && c.collections?.includes(viewing.id)) items.push({ label: t('library.remove_from_name', { name: viewing.name }), onClick: async () => { await lib('collection_remove', { id: viewing.id, clip: c.id }); refreshAll(); } });
  items.push({ label: t('library.new_collection_with_this_clip'), onClick: async () => { const k = await newCollection(); if (k) { await lib('collection_add', { id: k.id, clips: [c.id] }); refreshAll(); } } });
  return items;
}

function addToSentence(c) {
  ui.sentence = `${ui.sentence} ${c.title}`.trim();
  els.sentenceIn.value = ui.sentence;
  updateSentence();
}

async function play(c, preview = false) {
  try {
    await lib(preview ? 'preview' : 'play', { id: c.id });
  } catch (e) {
    ditto.toast(String(e));
  }
}

function onSearchKey(e) {
  const items = results.items;
  if (e.key === 'ArrowDown') {
    e.preventDefault();
    ui.cursor = Math.min(items.length - 1, ui.cursor + 1);
    drawTable({ follow: true });
  } else if (e.key === 'ArrowUp') {
    e.preventDefault();
    ui.cursor = Math.max(0, ui.cursor - 1);
    drawTable({ follow: true });
  } else if (e.key === 'Enter' && items[ui.cursor]) {
    e.preventDefault();
    const c = items[ui.cursor];
    if (e.shiftKey) {
      addToSentence(c);
    } else {
      play(c, e.ctrlKey);
    }
  } else if (e.key === 'Escape') {
    if (ui.query) {
      ui.query = '';
      e.target.value = '';
      search();
    } else {
      lib('stop');
    }
  }
}

// ---------------------------------------------------------------- editor

// How long a double-click can take: the list holds still until then, so the
// second click (which plays the clip) lands on the same row.
const DOUBLE_CLICK_MS = 320;
let editorDraw = 0;
let editorTimer = 0;

/** Opens the clicked clip's editor. Closing one further up can move the list, so that waits. */
function openEditorSoon() {
  clearTimeout(editorTimer);
  if (els.shown === ui.selected) return;
  if (!els.shown) drawEditor({ reveal: true });
  else editorTimer = setTimeout(() => drawEditor({ reveal: true }), DOUBLE_CLICK_MS);
}

/** Draws the selected clip's editor under its row. `reveal` scrolls to it. */
async function drawEditor({ reveal = false } = {}) {
  const draw = ++editorDraw;
  clearTimeout(editorTimer);
  const box = els.editor;
  if (ui.trimFor !== ui.selected) { ui.trim = null; ui.trimFor = ui.selected; }
  let c = null;
  if (ui.selected) {
    try {
      c = await lib('get', { id: ui.selected });
    } catch {
      if (draw === editorDraw) ui.selected = null;
    }
    // A newer click or page change got here first.
    if (draw !== editorDraw || box !== els.editor) return;
  }
  // Closing an editor further up must not move the clip you clicked.
  const moved = els.shown !== ui.selected;
  const topBefore = c && moved ? clipRow(c.id)?.getBoundingClientRect().top : null;
  clear(box);
  if (!c) {
    els.shown = null;
    drawTable();
    return;
  }
  const save = async (patch) => {
    try {
      const v = await lib('update', { id: c.id, ...patch });
      ui.selected = v.id;
      await loadFacets();
      await search();
      if ('title' in patch) await ditto.refresh();
      drawEditor();
    } catch (e) {
      ditto.toast(String(e));
    }
  };
  const field = (label, input) => h('label.col', { style: { gap: '5px' } }, h('span.muted', { style: { fontSize: '12px' } }, label), input);
  const titleIn = h('input.input.clip-name', { value: c.needs_title ? '' : c.title, placeholder: c.needs_title ? t('library.type_what_you_said') : '', 'aria-label': t('library.title_field'), onChange: (e) => save({ title: e.target.value }), onKeydown: (e) => { if (e.key === 'Enter') e.target.blur(); } });
  const tagsIn = h('input.input', { value: c.tags.join(', '), placeholder: t('library.greeting_reaction'), 'aria-label': t('library.tags'), onChange: (e) => save({ tags: e.target.value.split(',') }) });
  const trigIn = h('input.input', { value: c.trigger ?? '', placeholder: t('library.say_this_to_play_it'), 'aria-label': t('library.trigger_phrase'), onChange: (e) => save({ trigger: e.target.value }) });
  const key = ditto.hotkeyFor(`library.play.${c.id}`);
  const capture = async (btn) => {
    btn.textContent = t('common.press_keys');
    const chord = await captureHotkey();
    if (chord) {
      if (!c.action) await lib('update', { id: c.id, action: true });
      await api.call('bind', { action: `library.play.${c.id}`, chord });
      ditto.toast(t('library.chord_plays_title', { chord, title: c.title }));
    }
    await ditto.refresh();
    search();
    drawEditor();
  };
  box.append(h('div.clip-editor',
    h('div.row.wrap', { style: { justifyContent: 'space-between' } },
      titleIn,
      h('div.row',
        h('button.btn.icon-btn', { type: 'button', 'aria-label': c.favorite ? t('common.unfavorite') : t('common.favorite'), 'aria-pressed': String(c.favorite), class: c.favorite ? 'toggle-accent' : '', onClick: () => save({ favorite: !c.favorite }) }, svg(icons.star, 16)),
        h('button.btn', { type: 'button', onClick: () => play(c, true) }, t('library.preview')),
        h('button.btn.primary', { type: 'button', onClick: () => play(c) }, svg(icons.play, 12), ` ${t('library.play_to_mic')}`),
        h('button.btn.icon-btn', { type: 'button', 'aria-label': t('library.close_editor'), onClick: () => { ui.selected = null; drawEditor(); drawTable(); } }, svg(icons.x, 16)))),
    h('div.editor-grid',
      field(t('library.hotkey'), h('div.row', key ? h('span.keycap', key) : h('span.muted', t('library.no_hotkey')), h('button.btn.sm', { type: 'button', onClick: (e) => capture(e.currentTarget) }, key ? t('common.change') : t('common.set')), key ? h('button.btn.sm', { type: 'button', onClick: async () => { await api.call('bind', { action: `library.play.${c.id}`, chord: null }); await ditto.refresh(); drawEditor(); search(); } }, t('common.clear')) : null)),
      field(t('library.level_db', { db: `${c.gain_db > 0 ? '+' : ''}${c.gain_db.toFixed(1)}` }), h('input', { type: 'range', min: -30, max: 12, step: 0.5, value: c.gain_db, 'aria-label': t('common.level'), style: { '--fill': `${((c.gain_db + 30) / 42) * 100}%` }, onChange: (e) => save({ gain_db: Number(e.target.value) }) })),),
    h('div.col', { style: { gap: '6px' } },
      h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('library.takes_count', { count: c.take_list.length })), h('button.btn.sm', { type: 'button', onClick: () => openRecorder({ titles: [c.needs_title ? '' : c.title], onDone: () => drawEditor() }) }, svg(icons.record, 12), ` ${t('library.record_another_take')}`)),
      c.take_list.map((tk, i) => h('div.take-row', { class: i === c.best ? 'best' : '' },
        h('button.play-btn', { type: 'button', 'aria-label': t('library.preview_take', { n: i + 1 }), onClick: () => lib('preview', { id: c.id, take: i }) }, svg(icons.play, 12)),
        h('span.mono', `#${i + 1}`),
        wave(tk.peaks, { w: 220, h: 22, color: i === c.best ? 'var(--accent)' : 'var(--text-3)' }),
        h('span.mono.muted', fmtLen(tk.ms)),
        h('button.btn.sm', { type: 'button', 'aria-pressed': String(ui.trim === i), class: tk.trim ? 'toggle-accent' : '', title: t('library.trim_explain'), onClick: () => { ui.trim = ui.trim === i ? null : i; drawEditor(); } }, t('library.trim')),
        i === c.best ? h('span.chip', t('library.best_chip')) : h('button.btn.sm', { type: 'button', onClick: () => save({ best: i }) }, t('library.make_best')),
        h('button.btn.sm.icon-btn.danger', { type: 'button', 'aria-label': t('library.delete_take', { n: i + 1 }), onClick: async () => { if (await confirmBox(t('library.delete_take_confirm', { n: i + 1 }), c.take_list.length === 1 ? t('library.this_is_only_take_so') : t('library.audio_file_is_removed'))) { ui.trim = null; const v = await lib('delete_take', { id: c.id, take: i }); if (!v) ui.selected = null; await loadFacets(); search(); drawEditor(); } } }, svg(icons.trash, 14))))),
    ui.trim != null && c.take_list[ui.trim] ? trimEditor(c, ui.trim) : null,
    h('details.more', { open: ui.more, onToggle: (e) => { ui.more = e.currentTarget.open; } },
      h('summary', svg(icons.right, 14), h('span.label', t('library.more')), h('span.muted', t('library.more_about'))),
      h('div.editor-grid',
        field(t('library.tags_comma_separated'), tagsIn),
        field(t('library.kind'), segmented([['word', t('library.word')], ['phrase', t('library.phrase')], ['sound', t('library.sound')]], c.kind, (v) => save({ kind: v }), t('library.kind'))),
        field(t('library.delivery'), h('select.input', { 'aria-label': t('library.delivery'), onChange: (e) => save({ delivery: e.target.value }) }, h('option', { value: '' }, t('library.any_delivery')), DELIVERIES.map((d) => h('option', { value: d, selected: c.delivery === d }, deliveryName(d))))),
        field(t('library.trigger_phrase'), trigIn),
        field(t('library.in_collections'), h('div.row.wrap', { style: { gap: '6px' } },
          collections.map((k) => {
            const inIt = c.collections?.includes(k.id);
            return h('button.chip', { type: 'button', 'aria-pressed': String(!!inIt), title: inIt ? t('library.remove_from_name', { name: k.name }) : t('library.add_to_name', { name: k.name }), onClick: async () => {
              if (inIt) await lib('collection_remove', { id: k.id, clip: c.id });
              else await lib('collection_add', { id: k.id, clips: [c.id] });
              await refreshAll();
              drawEditor();
            } }, inIt ? '✓ ' : '+ ', k.name);
          }),
          h('button.chip', { type: 'button', onClick: async () => { const k = await newCollection(); if (k) { await lib('collection_add', { id: k.id, clips: [c.id] }); await refreshAll(); drawEditor(); } } }, t('library.new_collection_chip')))),
        field(t('library.play_through_voice_effects'), h('div.row', switchEl(c.through_fx, (on) => save({ through_fx: on }), t('library.through_effects')), h('span.muted', { style: { fontSize: '12px' } }, c.through_fx ? t('library.sounds_like_your_current_preset') : t('library.plays_clean')))),)),
    h('div.row', { style: { justifyContent: 'space-between' } },
      h('span.muted.mono', { style: { fontSize: '12px' } }, t('library.played_plays', { plays: c.plays })),
      h('button.btn.danger', { type: 'button', onClick: async () => { if (await confirmBox(t('library.delete_title_confirm', { title: c.title }), t('library.delete_takes_note', { count: c.takes }))) { await lib('delete', { id: c.id }); ui.selected = null; await loadFacets(); search(); drawEditor(); ditto.refresh(); } } }, t('library.delete_clip'))),
  ));
  if (moved) {
    els.shown = c.id;
    drawTable();
    const top = clipRow(c.id)?.getBoundingClientRect().top;
    if (topBefore != null && top != null) box.closest('.page-body')?.scrollBy({ top: top - topBefore });
  }
  if (reveal) setTimeout(() => { if (els.shown === c.id && box === els.editor) revealEditor(); }, DOUBLE_CLICK_MS);
}

/**
 * Trim editor for take `i` of clip `c`: the whole recording with two handles.
 * Only the part between them plays; the file is never cut, so it can be
 * widened again past what auto-trim picked.
 */
function trimEditor(c, i) {
  const box = h('div.trim-editor', h('span.muted', '…'));
  (async () => {
    const w = await lib('take_wave', { id: c.id, take: i, bars: 240 });
    const total = Math.max(1, w.file_ms);
    let [a, b] = w.trim ?? [0, total];
    const svgWave = wave(w.peaks, { w: 480, h: 64, color: 'var(--text-3)' });
    svgWave.querySelector('svg')?.setAttribute('preserveAspectRatio', 'none');
    const shadeL = h('div.trim-shade');
    const shadeR = h('div.trim-shade');
    const label = h('span.mono.muted', { style: { fontSize: '12px', whiteSpace: 'nowrap' } });
    const handle = (which) => h('div.trim-handle', { role: 'slider', tabindex: 0, 'aria-label': which === 0 ? t('library.trim_start') : t('library.trim_end'), 'aria-valuemin': 0, 'aria-valuemax': total });
    const hA = handle(0);
    const hB = handle(1);
    const view = h('div.trim-view', svgWave, shadeL, shadeR, hA, hB);
    const pct = (ms) => `${(ms / total) * 100}%`;
    const place = () => {
      shadeL.style.left = '0';
      shadeL.style.width = pct(a);
      shadeR.style.left = pct(b);
      shadeR.style.right = '0';
      hA.style.left = pct(a);
      hB.style.left = pct(b);
      hA.setAttribute('aria-valuenow', Math.round(a));
      hB.setAttribute('aria-valuenow', Math.round(b));
      label.textContent = t('library.trim_range', { start: fmtLen(a), end: fmtLen(b), len: fmtLen(b - a) });
    };
    const MIN = 50;
    const setEdge = (which, ms) => {
      ms = Math.round(Math.min(total, Math.max(0, ms)));
      if (which === 0) a = Math.min(ms, b - MIN);
      else b = Math.max(ms, a + MIN);
      place();
    };
    const commit = async () => {
      try {
        await lib('set_trim', { id: c.id, take: i, start_ms: Math.round(a), end_ms: Math.round(b) });
        drawEditor();
      } catch (e) {
        ditto.toast(String(e));
      }
    };
    for (const [el, which] of [[hA, 0], [hB, 1]]) {
      el.addEventListener('pointerdown', (e) => {
        e.preventDefault();
        el.setPointerCapture(e.pointerId);
        const r = view.getBoundingClientRect();
        const move = (ev) => setEdge(which, ((ev.clientX - r.left) / r.width) * total);
        const up = () => { el.removeEventListener('pointermove', move); el.removeEventListener('pointerup', up); commit(); };
        el.addEventListener('pointermove', move);
        el.addEventListener('pointerup', up);
      });
      el.addEventListener('keydown', (e) => {
        const step = e.shiftKey ? 100 : 10;
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        e.preventDefault();
        setEdge(which, (which === 0 ? a : b) + (e.key === 'ArrowLeft' ? -step : step));
      });
      el.addEventListener('keyup', (e) => { if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') commit(); });
    }
    place();
    clear(box).append(
      view,
      h('div.row.wrap', { style: { justifyContent: 'space-between', gap: '8px' } },
        label,
        h('div.row.wrap', { style: { gap: '6px' } },
          h('button.btn.sm', { type: 'button', onClick: () => lib('preview', { id: c.id, take: i }) }, svg(icons.play, 12), ` ${t('library.preview')}`),
          w.auto_trim
            ? h('button.btn.sm', { type: 'button', onClick: async () => { await lib('set_trim', { id: c.id, take: i, reset: true }); drawEditor(); } }, t('library.trim_reset_auto'))
            : null,
          h('button.btn.sm', { type: 'button', onClick: () => { a = 0; b = total; place(); commit(); } }, t('library.trim_whole')),
          h('button.btn.sm', { type: 'button', onClick: () => { ui.trim = null; drawEditor(); } }, t('common.done')))),
      h('span.muted', { style: { fontSize: '12px' } }, t('library.trim_explain')));
  })().catch((e) => { clear(box).append(h('span.muted', String(e))); });
  return box;
}

// ---------------------------------------------------------------- sentence builder

let sentenceResult = null;

const updateSentence = debounce(async () => {
  ui.sentence = els.sentenceIn.value;
  sentenceResult = ui.sentence.trim() ? await lib('sentence', { text: ui.sentence }) : null;
  drawSentence();
}, 120);

function drawSentence() {
  const box = clear(els.chips);
  const r = sentenceResult;
  els.tuning.hidden = !r;
  if (!r) {
    box.append(h('span.muted', { style: { fontSize: '13px' } }, t('library.words_you_have_recorded_turn')));
    els.missing.textContent = '';
    return;
  }
  for (const p of r.pieces) {
    if (p.clip) {
      box.append(h('button.word-chip', { type: 'button', title: t('library.clip_and_takes', { title: p.clip.title, count: p.clip.takes }), onClick: () => lib('preview', { id: p.clip.id }) }, p.text, p.text.includes(' ') ? h('span.tag', t('library.kind_phrase')) : null, p.clip.takes > 1 ? h('span.tag', `${p.clip.takes}`) : null));
    } else {
      box.append(h('span.word-chip.missing', p.text, h('button.rec-mini', { type: 'button', 'aria-label': t('library.record_text', { text: p.text }), onClick: () => openRecorder({ titles: [p.text], onDone: () => updateSentence() }) }, t('library.rec'))));
    }
  }
  els.missing.textContent = r.missing.length ? t('library.missing_words', { words: r.missing.join(', ') }) : t('library.every_word_is_ready');
}

function sentenceIds() {
  return sentenceResult?.pieces.filter((p) => p.clip).map((p) => p.clip.id) ?? [];
}

async function sentenceCard() {
  const cfg = await lib('settings');
  els.sentenceIn = h('input.input', { value: ui.sentence, placeholder: t('library.type_sentence'), 'aria-label': t('library.sentence'), style: { width: '100%', fontSize: '16px', height: '42px' }, onInput: updateSentence, onKeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); playSentence(e.ctrlKey); } } });
  els.chips = h('div.chips');
  els.missing = h('span.muted', { style: { fontSize: '12px' } });
  const slider = (label, key, max) => {
    const val = h('span.mono', `${cfg[key]} ms`);
    return h('label.col', { style: { gap: '4px', flex: 1 } },
      h('span.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, h('span.muted', label), val),
      h('input', { type: 'range', min: 0, max, step: 1, value: cfg[key], 'aria-label': label, style: { '--fill': `${(cfg[key] / max) * 100}%` }, onInput: (e) => { val.textContent = t('library.value_ms', { value: e.target.value }); e.target.style.setProperty('--fill', `${(e.target.value / max) * 100}%`); }, onChange: (e) => lib('set_settings', { [key]: Number(e.target.value) }) }));
  };
  const takes = h('div.row.wrap', { style: { justifyContent: 'space-between', gap: '8px' } },
    h('span.muted', { style: { fontSize: '12px' } }, t('library.words_with_several_takes_use')),
    segmented([['best', t('library.best_take')], ['rotate', t('library.each_in_turn')], ['random', t('library.random')]], cfg.take_mode, (v) => lib('set_settings', { take_mode: v }), t('library.which_take_to_use')));
  // Only once there is a sentence to tune.
  els.tuning = h('div.col', { style: { gap: '12px' }, hidden: true },
    h('div.row', { style: { gap: '16px' } }, slider(t('library.gap'), 'gap_ms', 300), slider(t('library.crossfade'), 'crossfade_ms', 60)),
    takes);
  const card = h('section.card.sentence-card',
    h('div.col', { style: { gap: '2px' } }, h('h2.title', t('library.sentence_builder')), h('span.muted', { style: { fontSize: '12px' } }, t('library.your_voice_word_by_word'))),
    els.sentenceIn,
    els.chips,
    els.missing,
    els.tuning,
    h('div.row.wrap.sentence-actions',
      h('button.btn', { type: 'button', onClick: () => playSentence(true) }, t('library.preview')),
      h('button.btn.primary', { type: 'button', onClick: () => playSentence(false) }, svg(icons.play, 12), ` ${t('library.play_to_mic')}`),
      h('button.btn', { type: 'button', onClick: saveSentence }, t('library.save_as_clip'))),
  );
  if (ui.sentence) updateSentence();
  else drawSentence();
  return card;
}

async function playSentence(preview) {
  const ids = sentenceIds();
  if (!ids.length) return;
  try {
    await lib('play_sequence', { ids, preview });
  } catch (e) {
    ditto.toast(String(e));
  }
}

async function saveSentence() {
  const ids = sentenceIds();
  if (!ids.length) return;
  const title = sentenceResult.pieces.filter((p) => p.clip).map((p) => p.text).join(' ');
  const c = await lib('save_sequence', { ids, title: title.charAt(0).toUpperCase() + title.slice(1) });
  ditto.toast(t('library.saved_title', { title: c.title }));
  await loadFacets();
  search();
}

// ---------------------------------------------------------------- pads

let padClips = [];

function nextFreePad() {
  const used = new Set(padClips.map((c) => c.pad));
  let n = 1;
  while (used.has(n)) n++;
  return n;
}

async function padsCard() {
  const board = collections.find((k) => k.id === ui.board);
  if (!board) {
    padClips = [];
    return h('section.card.pads-card',
      h('h2.title', t('library.pads')),
      h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('library.pads_live_in_collections_so')),
      h('button.btn', { type: 'button', onClick: newCollection }, svg(icons.plus, 12), ` ${t('library.new_collection')}`));
  }
  padClips = await lib('pads', { id: board.id });
  const pages = Math.max(1, Math.ceil((Math.max(...padClips.map((c) => c.pad), 0) + 1) / PADS_PER_PAGE));
  ui.padPage = Math.min(ui.padPage, pages - 1);
  const place = async (n, clip) => { await lib('set_pad', { id: board.id, pad: n, clip }); refreshAll(); };
  // Dropping a clip puts it on the pad; dropping another pad moves (or swaps) it.
  const droppable = (el, n) => dropTarget(el, async (it) => {
    if (!it?.clip || it.pad === n) return;
    if (it.pad) {
      const here = padClips.find((p) => p.pad === n);
      await lib('set_pad', { id: board.id, pad: it.pad, clip: here?.id });
    }
    place(n, it.clip);
  });
  const grid = h('div.pad-grid');
  // The rows in use, plus an empty one to fill next.
  const first = ui.padPage * PADS_PER_PAGE;
  const lastUsed = Math.max(0, ...padClips.map((c) => c.pad - first).filter((k) => k <= PADS_PER_PAGE));
  const shown = Math.min(PADS_PER_PAGE, (Math.ceil(lastUsed / PADS_PER_ROW) + 1) * PADS_PER_ROW);
  for (let k = 0; k < shown; k++) {
    const n = first + k + 1;
    const c = padClips.find((p) => p.pad === n);
    if (c) {
      const key = ditto.hotkeyFor(`library.play.${c.id}`);
      grid.append(droppable(dragSource(h('button.pad', {
        type: 'button', class: ui.playing.has(c.id) ? 'playing' : '', title: c.title, 'data-clip': c.id, 'data-color': c.color ?? null,
        onClick: () => play(c),
        onContextmenu: (e) => contextMenu(e, [
          { label: t('library.play_to_mic'), onClick: () => play(c) },
          { label: t('library.preview_only_me'), onClick: () => play(c, true) },
          { label: t('library.edit_clip'), onClick: () => { ui.selected = c.id; drawTable(); drawEditor({ reveal: true }); } },
          null,
          { header: t('library.pad_colour') },
          { swatches: [null, ...Object.keys(PAD_COLORS)].map((v) => ({ value: v, label: v ? PAD_COLORS[v]() : t('library.color_none'), checked: (c.color ?? null) === v })), onPick: (color) => lib('set_pad_color', { id: board.id, clip: c.id, color }).then(refreshAll) },
          null,
          { label: t('library.remove_from_pad'), danger: true, onClick: () => lib('set_pad', { id: board.id, pad: n }).then(refreshAll) },
        ]),
      }, h('span.pad-title', c.title), key ? h('span.keycap', key) : h('span.pad-n.mono', String(n))), () => ({ label: c.title, clip: c.id, pad: n })), n));
    } else {
      grid.append(droppable(h('button.pad.empty', { type: 'button', title: ui.selected ? t('library.put_selected_clip_here') : t('library.drag_clip_here_or_select'), onClick: () => { if (!ui.selected) return ditto.toast(t('library.drag_clip_here_hint')); place(n, ui.selected); } }, svg(icons.plus, 16)), n));
    }
  }
  const boardPick = h('select.input.sm', { 'aria-label': t('library.soundboard'), onChange: (e) => { if (e.target.value === '+') { newCollection(); return; } ui.board = e.target.value; ui.padPage = 0; refreshAll(); } },
    collections.map((k) => h('option', { value: k.id, selected: k.id === board.id }, k.name)),
    h('option', { value: '+' }, t('library.new_collection_option')));
  return h('section.card.pads-card',
    h('div.row.wrap', { style: { justifyContent: 'space-between', gap: '8px' } },
      h('div.row', { style: { gap: '8px', minWidth: 0 } }, h('h2.title', t('library.pads')), boardPick),
      h('div.row', { style: { gap: '6px', flex: 1, justifyContent: 'flex-end' } },
        pages < 2 ? null : h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('library.previous_page'), disabled: ui.padPage === 0, onClick: () => { ui.padPage--; refreshAll(); } }, svg(icons.left, 14)),
        h('button.pad-page-name', { type: 'button', title: t('library.rename_page'), onClick: async () => {
          const name = await prompt(t('library.page_name_title', { n: ui.padPage + 1 }), board.page_names?.[ui.padPage] ?? '', t('library.page_name_placeholder'));
          if (name == null) return;
          await lib('set_page_name', { id: board.id, page: ui.padPage, name });
          refreshAll();
        } }, [board.page_names?.[ui.padPage], pages > 1 || !board.page_names?.[ui.padPage] ? `${ui.padPage + 1}/${pages}` : null].filter(Boolean).join(' · ')),
        pages < 2 ? null : h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('library.next_page'), disabled: ui.padPage >= pages - 1, onClick: () => { ui.padPage++; refreshAll(); } }, svg(icons.right, 14)),
        h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('library.stop_all_clips'), title: t('library.stop_all_clips'), onClick: () => lib('stop') }, svg(icons.stop, 12)))),
    grid,
    h('span.muted', { style: { fontSize: '12px' } }, t('library.drag_clips_onto_pads_right')));
}

// ---------------------------------------------------------------- now playing

const fmtTime = (s) => `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, '0')}`;

// Pages where the player stays out of the way.
const NO_PLAYER_ON = new Set(['settings', 'extensions']);

/** Where the player sits, from Settings › Appearance: a bar along the
 *  bottom of the page area, a floating box in the middle of the page, or
 *  docked in the sidebar. None of them move between pages. */
const playerMode = () => {
  // The narrow sidebar has only icons, so a docked player moves to the bottom bar.
  const narrow = ditto.narrow.matches;
  const v = ditto.state?.settings?.appearance?.player_position;
  return v === 'page' || v === 'window' ? 'page' : v === 'sidebar' && !narrow ? 'sidebar' : 'strip';
};

/**
 * A row per playing clip: where it is, click or drag to jump, and stop.
 * One for the whole app, shown while something plays.
 */
function nowPlayingBar() {
  const rows = new Map();
  const box = h('div.now-playing', { 'data-part': 'now-playing', hidden: true });
  const eq = h('span.np-eq', { 'aria-hidden': 'true' }, h('i'), h('i'), h('i'), h('i'));
  const count = h('span.np-count');
  const expand = h('button.btn.sm.np-expand', { type: 'button', onClick: () => { ui.npOpen = !ui.npOpen; show(); } });
  const stopAll = h('button.btn.sm.np-all', { type: 'button', onClick: () => lib('stop') }, svg(icons.stop, 11), ` ${t('library.stop_all')}`);
  const head = h('div.np-head', eq, count, expand, stopAll);
  const rowsBox = h('div.np-list');
  box.append(head, rowsBox);
  const pageId = () => decodeURIComponent(location.hash.slice(1).split(/[/?]/)[0] || '');
  const show = () => {
    const mode = playerMode();
    // The sidebar never covers a page, so it stays on every page.
    box.hidden = rows.size === 0 || (mode !== 'sidebar' && NO_PLAYER_ON.has(pageId()));
    box.className = `now-playing mode-${mode}${ui.npOpen && rows.size > 1 ? ' open' : ''}`;
    document.body.dataset.player = box.hidden ? '' : mode;
    // Docked: inside the sidebar, above Extensions (the rail can redraw, so check each time).
    const foot = document.querySelector('.rail-foot');
    if (mode === 'sidebar' && foot && box.parentElement !== foot) foot.prepend(box);
    if (mode !== 'sidebar' && box.parentElement !== document.body) document.body.append(box);
    count.textContent = rows.size > 1 ? t('library.n_playing', { count: rows.size }) : t('library.playing_now');
    expand.hidden = mode !== 'strip' || rows.size < 2;
    expand.textContent = ui.npOpen ? t('library.show_fewer') : t('library.show_all_playing');
    stopAll.hidden = rows.size < 2;
  };
  ditto.onState(() => show());
  ditto.narrow.addEventListener('change', () => show());

  const seekFrom = (voice, len, bar) => (ev) => {
    const at = (x) => {
      const r = bar.getBoundingClientRect();
      lib('seek', { voice, secs: Math.max(0, Math.min(1, (x - r.left) / r.width)) * len });
    };
    at(ev.clientX);
    bar.setPointerCapture(ev.pointerId);
    let last = 0;
    const move = (e) => { if (e.timeStamp - last > 60) { last = e.timeStamp; at(e.clientX); } };
    const up = () => { bar.removeEventListener('pointermove', move); bar.removeEventListener('pointerup', up); };
    bar.addEventListener('pointermove', move);
    bar.addEventListener('pointerup', up);
  };
  const update = (list) => {
    const live = new Set(list.map((p) => p.voice));
    for (const [v, r] of rows) if (!live.has(v)) { r.el.remove(); rows.delete(v); }
    for (const p of list) {
      let r = rows.get(p.voice);
      if (!r) {
        const fill = h('span');
        const bar = h('div.np-bar', { title: t('library.click_or_drag_to_jump'), role: 'slider', 'aria-label': t('library.position_in_title', { title: p.title }) }, fill);
        bar.addEventListener('pointerdown', seekFrom(p.voice, p.len, bar));
        const time = h('span.mono.np-time');
        const el = h('div.np-row',
          h('span.np-title', p.title, p.preview ? h('span.chip', { style: { marginLeft: '6px' } }, t('library.only_you')) : null),
          bar, time,
          h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('library.stop_title', { title: p.title }), title: t('library.stop'), onClick: () => lib('stop', { voice: p.voice }) }, svg(icons.stop, 12)));
        r = { el, fill, time };
        rows.set(p.voice, r);
        rowsBox.append(el);
      }
      r.fill.style.width = `${Math.min(100, (p.pos / Math.max(p.len, 0.01)) * 100)}%`;
      const text = `${fmtTime(p.pos)} / ${fmtTime(p.len)}`;
      if (r.time.textContent !== text) r.time.textContent = text;
    }
    if (rows.size < 2) ui.npOpen = false;
    show();
  };
  ditto.api.on('library:now_playing', update);
  // The positions stop coming when nothing plays; ask once more so finished rows go.
  ditto.api.on('library:playing', (ids) => { if (!ids.length) update([]); else lib('now_playing').then(update).catch(() => {}); });
  window.addEventListener('hashchange', show);
  lib('now_playing').then(update).catch(() => {});
  return box;
}

document.body.append(nowPlayingBar());

// ---------------------------------------------------------------- register

ditto.registerPage({
  id: 'library',
  title: t('library.title'),
  icon: icons.library,
  section: 'modules',
  order: 10,
  async render(body) {
    // Clips may have finished while this page was closed.
    const status = await lib('status').catch(() => null);
    if (status) ui.playing = new Set(status.playing);
    await loadFacets();
    els = {};
    els.tbody = h('tbody');
    els.count = h('span.mono.muted');
    els.editor = h('div.editor-host');
    els.editorRow = h('tr.editor-row', h('td', { colSpan: 7 }, els.editor));
    els.shown = null; // the clip whose editor is open
    const searchIn = h('input', { type: 'search', placeholder: t('library.find_word_or_phrase_typos'), title: t('library.enter_play_ctrl_enter_preview'), value: ui.query, 'aria-label': t('common.search_clips'), onKeydown: onSearchKey, onInput: debounce((e) => { ui.query = e.target.value; ui.cursor = 0; search(); }, 60) });
    const table = h('table.clip-table',
      h('thead', h('tr', h('th', { style: { width: '44px' } }), h('th', t('library.clip')), h('th', t('library.wave')), h('th', t('library.takes')), h('th', t('library.trigger')), h('th', t('library.key')), h('th', { style: { textAlign: 'right' } }, t('library.len')))),
      els.tbody);
    const center = h('section.lib-center',
      h('div.row', { style: { gap: '8px' } },
        h('label.search.big.grow', svg(icons.search, 20), searchIn),
        h('button.btn.rec.tall', { type: 'button', title: ditto.hotkeyFor('library.record') ? t('library.hold_to_record', { key: ditto.hotkeyFor('library.record') }) : t('library.record_clip'), onClick: () => openRecorder() }, svg(icons.record, 12), ` ${t('library.record')}`),
        h('button.btn.tall', { type: 'button', title: t('library.import_wav_mp3_ogg_or'), onClick: () => lib('import', { collection: viewedCollection() }) }, t('common.import'))),
      h('div.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, els.count,
        h('span.grow'),
        h('button.btn.sm', { type: 'button', 'data-part': 'lib-quick-search', title: t('library.same_popup_opens_over_games'), onClick: () => api.call('run_action', { action: 'library.search' }) }, t('library.quick_search'), ditto.hotkeyFor('library.search') ? h('span.keycap', { style: { marginLeft: '6px' } }, ditto.hotkeyFor('library.search')) : null),
        ui.query ? null : h('select.input.sm', { 'aria-label': t('library.sort'), onChange: (e) => { ui.sort = e.target.value; search(); } }, [['recent', t('library.newest')], ['az', t('library.a_to_z')], ['plays', t('library.most_played')]].map(([v, n]) => h('option', { value: v, selected: ui.sort === v }, n)))),
      h('div.table-wrap', table));
    els.side = sidebar();
    els.pads = await padsCard();
    body.append(ditto.routeNotice('library', t('library.your_clips'), ['mic']), h('div.lib-layout', els.side, center, h('div.lib-right', await sentenceCard(), els.pads)));
    await search();
    if (ui.selected) drawEditor();
    searchIn.focus();

    ditto.onPage('library:changed', async () => {
      await refreshAll();
      // Keep the open clip current (an auto-title just arrived, say), unless you're typing in it.
      if (!els.editor?.contains(document.activeElement)) drawEditor();
    });
    ditto.onPage('library:transcribed', ({ id, from }) => {
      // The new recording may have been merged into an existing clip as another take.
      if (ui.selected === from && from !== id && !els.editor?.contains(document.activeElement)) {
        ui.selected = id;
        drawEditor();
      }
    });
    ditto.onPage('library:playing', (ids) => {
      ui.playing = new Set(ids);
      drawTable();
      document.querySelectorAll('.pad[data-clip]').forEach((p) => p.classList.toggle('playing', ui.playing.has(p.dataset.clip)));
    });
    ditto.onPage('library:recorded', async (clip) => {
      if (clip.needs_title) ui.selected = clip.id;
      await refreshAll();
      drawEditor();
    });
  },
});

// ---------------------------------------------------------------- settings section

function fmtMb(b) {
  return `${Math.round(b / 1e6)} MB`;
}

ditto.registerSettings({
  id: 'library',
  title: t('library.library_speech'),
  order: 10,
  async render(box) {
    const [cfg, sp] = await Promise.all([lib('settings'), lib('speech_status')]);
    const set = (patch) => lib('set_settings', patch);
    const progress = h('span.mono.muted', { style: { fontSize: '12px' } });
    const modelRow = (m) => {
      const active = sp.selected === m.name;
      const dl = sp.downloading?.name === m.name;
      const use = async () => { await lib('set_speech', { model: m.name }); rerender(); };
      return h('div.hotkey-row',
        h('div.col.grow', { style: { gap: '1px' } },
          h('span', { style: { fontWeight: 700 } }, m.name, active && m.installed ? h('span.chip', { style: { marginLeft: '8px', color: 'var(--accent)', borderColor: 'var(--accent)' } }, t('library.in_use')) : null),
          h('span.muted', { style: { fontSize: '12px' } }, t('library.note_size_mb_mb', { note: m.note, size_mb: m.size_mb }))),
        m.installed && !active ? h('button.btn.sm', { type: 'button', onClick: use }, t('library.use_this_one')) : null,
        m.installed
          ? h('button.btn.sm', { type: 'button', onClick: async () => { await lib('delete_model', { name: m.name }); rerender(); } }, t('common.remove'))
          : h('button.btn.sm', { type: 'button', disabled: !!sp.downloading, onClick: async () => { try { await lib('download_model', { name: m.name }); ditto.toast(t('library.downloading_name', { name: m.name })); rerender(); } catch (e) { ditto.toast(String(e)); } } }, dl ? t('library.downloading') : t('library.download')));
    };
    ditto.onPage('library:model_progress', (p) => {
      progress.textContent = p.finished ? (p.error ? t('library.failed_error', { error: p.error }) : t('library.installed')) : p.total ? t('library.download_progress_of', { name: p.name, done: fmtMb(p.done), total: fmtMb(p.total) }) : t('library.download_progress', { name: p.name, done: fmtMb(p.done) });
      if (p.finished) setTimeout(rerender, 400);
    });
    box.append(
      h('div.card.col', { style: { gap: '14px' } },
        h('h2', t('library.speech_recognition')),
        h('p.muted', { style: { margin: 0 } }, t('library.ditto_can_name_your_recordings')),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('div.col', { style: { gap: 0 } }, h('span', t('library.listen_for_trigger_phrases')), h('span.muted', { style: { fontSize: '12px' } }, `${t('library.triggers_about')}${cfg.triggers ? '' : ` ${t('library.triggers_off_by_default')}`}`)),
          switchEl(cfg.triggers, async (on) => { await set({ triggers: on }); if (on && !sp.models.some((m) => m.installed)) ditto.toast(t('library.download_speech_model_first')); }, t('library.listen_for_trigger_phrases'))),
        h('div.row', { style: { justifyContent: 'space-between', gap: '16px' } },
          h('div.col', { style: { gap: 0 } }, h('span', t('library.trigger_key')), h('span.muted', { style: { fontSize: '12px' } }, t('library.trigger_key_explain'))),
          h('div.row', { style: { flexShrink: 0 } }, hotkeyPicker('library.trigger_hold', ditto.hotkeyFor('library.trigger_hold'), async () => { await ditto.refresh(); rerender(); }))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.name_new_recordings_automatically')), switchEl(sp.transcribe, async (on) => { await lib('set_speech', { transcribe: on }); }, t('library.name_recordings_automatically'))),
        h('div.col', { style: { gap: '0' } }, sp.models.map(modelRow)),
        sp.models.some((m) => m.installed) ? null : h('span.muted', { style: { fontSize: '12px' } }, t('library.download_one_to_start_it')),
        progress,
        sp.untitled ? h('div.row', h('button.btn', { type: 'button', disabled: !sp.models.some((m) => m.installed), onClick: async () => { try { const n = await lib('transcribe_untitled'); ditto.toast(t('library.listening_to_clips', { count: n })); } catch (e) { ditto.toast(String(e)); } } }, t('library.name_untitled_now', { count: sp.untitled }))) : null,
        h('p.muted', { style: { margin: 0, fontSize: '12px' } }, t('library.models_download_from_huggingface_co'))),
      h('div.card.col', { style: { gap: '14px' } },
        h('h2', t('library.recording')),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.record_with_effects_your_current')), switchEl(cfg.record_processed, (on) => set({ record_processed: on }), t('library.record_with_effects'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.trim_silence_at_both_ends')), switchEl(cfg.auto_trim, (on) => set({ auto_trim: on }), t('common.trim_silence'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.even_out_volume_of_every')), switchEl(cfg.normalize, (on) => set({ normalize: on }), t('library.normalize'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.same_title_adds_another_take')), switchEl(cfg.merge_takes, (on) => set({ merge_takes: on }), t('library.merge_takes'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.ask_for_title_when_hotkey')), switchEl(cfg.ask_title, (on) => set({ ask_title: on }), t('library.ask_for_title'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.takes_in_sentences')), segmented([['best', t('library.best')], ['rotate', t('library.each_in_turn')], ['random', t('library.random')]], cfg.take_mode, (v) => set({ take_mode: v }), t('library.take_mode'))),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('library.keep_preroll_ms_ms_from', { preroll_ms: cfg.preroll_ms })), h('input', { type: 'range', min: 0, max: 1000, step: 50, value: cfg.preroll_ms, style: { width: '180px', '--fill': `${cfg.preroll_ms / 10}%` }, 'aria-label': t('library.pre_roll'), onChange: (e) => { set({ preroll_ms: Number(e.target.value) }); rerender(); } })),
        h('label.row', { style: { justifyContent: 'space-between' } }, h('span.col', { style: { gap: '2px' } }, h('span', t('library.clip_that_saves_last_clip', { clip_that_secs: cfg.clip_that_secs })), h('span.muted', { style: { fontSize: '12px' } }, ditto.hotkeyFor('library.clip_that') ? t('library.clip_that_explain_key', { key: ditto.hotkeyFor('library.clip_that') }) : t('library.clip_that_explain'))), h('input', { type: 'range', min: 3, max: 30, step: 1, value: cfg.clip_that_secs, style: { width: '180px', '--fill': `${((cfg.clip_that_secs - 3) / 27) * 100}%` }, 'aria-label': t('library.clip_that_length'), onChange: (e) => { set({ clip_that_secs: Number(e.target.value) }); rerender(); } }))),
    );
  },
});

// Trigger phrases fire anywhere in the app, so say what was heard.
// Track what's playing even while the page is closed, so nothing is left
// showing a stop button after it ends.
ditto.api.on('library:playing', (ids) => { ui.playing = new Set(ids); });
ditto.api.on('library:triggered', (hit) => ditto.toast(t('library.heard_heard_playing_title', { heard: hit.heard.trim(), title: hit.title })));
