// Voice page: effect chain, auto-generated parameter panel, presets, mixer.

import { t } from '../i18n.js';
import { h, clear, svg, icons, fmtValue, debounce } from '../dom.js';
import { knob, toUnit, paramControl, switchEl, prompt, confirmBox, contextMenu, mixFader, dragSource, dropTarget } from '../controls.js';
import { ditto, rerender } from '../app.js';

const api = ditto.api;
const ui = { selected: null, filter: '', tag: t('common.all') };

function presetHeader(snap) {
  const preset = snap.presets.find((p) => p.id === snap.active_preset);
  const totalLatency = snap.chain.filter((s) => s.enabled).reduce((a, s) => a + s.latency_ms, 0);
  return h(
    'div.row.wrap',
    { style: { alignItems: 'flex-end', gap: '16px' } },
    h('div.col', { style: { gap: '4px' } },
      h('span.label', t('voice.active_preset')),
      h('h2.display', { style: { margin: 0, fontSize: '46px', lineHeight: 1 } }, snap.bypass ? t('voice.clean_voice') : preset?.name ?? '—', snap.dirty ? h('span', { style: { color: 'var(--warn)', fontSize: '28px' }, title: t('voice.unsaved_changes') }, ' •') : null)),
    h('span.mono.muted', { style: { fontSize: '12px', paddingBottom: '6px' } }, snap.bypass ? t('voice.effects_skipped_waiting', { preset: preset?.name ?? '' }) : t('voice.count_effects_total_latency_ms', { count: snap.chain.length, total_latency: totalLatency.toFixed(1) })),
    h('div.row', { style: { marginLeft: 'auto' }, 'data-part': 'preset-actions' },
      snap.dirty ? h('button.btn.primary', { type: 'button', onClick: () => savePreset(null) }, t('voice.save')) : null,
      h('button.btn', { type: 'button', onClick: async () => {
        const name = await prompt(t('voice.save_preset_as'), preset ? t('voice.name_copy', { name: preset.name }) : t('voice.my_preset'));
        if (name) savePreset(name);
      } }, t('voice.save_as')),
      h('button.btn', { type: 'button', onClick: () => exportPreset(snap.active_preset) }, t('voice.share_preset'))),
  );
}

async function savePreset(name) {
  await api.call('save_preset', name ? { name } : {});
  ditto.toast(name ? t('voice.saved_name', { name }) : t('voice.preset_saved'));
  await ditto.refresh();
  rerender();
}

async function exportPreset(id) {
  const text = await api.call('export_preset', { id });
  try {
    await navigator.clipboard.writeText(text);
    ditto.toast(t('voice.preset_copied_paste_it_to'));
  } catch {
    ditto.toast(t('voice.could_not_copy_to_clipboard'));
  }
}

function tile(slot, i) {
  const sel = ui.selected === slot.uid;
  const primaries = slot.params.filter((p) => p.primary).slice(0, 2);
  const el = h(
    'button.fx-tile',
    { type: 'button', 'data-part': 'fx-tile', 'aria-pressed': String(sel), class: slot.enabled ? '' : 'off', onClick: () => { ui.selected = slot.uid; rerender(); }, onContextmenu: (e) => tileMenu(e, slot, i) },
    h('span.row', { style: { gap: '6px', width: '100%' } },
      h('span.mono.muted', { style: { fontSize: '10px' } }, String(i + 1).padStart(2, '0')),
      h('span.label', { style: { fontSize: '10px', letterSpacing: '.1em' } }, slot.category),
      h('span.led', { class: slot.enabled ? 'on' : '' })),
    h('span.fx-name', slot.name),
    h('span.row', { style: { marginTop: 'auto', gap: '6px' } },
      primaries.map((p) => h('span.col', { style: { alignItems: 'center', gap: '2px' } }, knob(toUnit(p, p.value)), h('span.mono.muted', { style: { fontSize: '10px' } }, p.name.slice(0, 4).toUpperCase())))),
  );
  // Drag a tile onto another to move it there.
  dragSource(el, () => ({ label: slot.name, fxUid: slot.uid }));
  dropTarget(el, async (item) => {
    if (!item?.fxUid || item.fxUid === slot.uid) return;
    await api.call('move_effect', { uid: item.fxUid, index: i });
    await ditto.refresh();
    rerender();
  });
  return el;
}

function tileMenu(e, slot, i) {
  const n = ditto.state.chain.length;
  const done = async (p) => { await p; await ditto.refresh(); rerender(); };
  contextMenu(e, [
    { label: slot.enabled ? t('voice.turn_off') : t('common.turn_on'), onClick: () => done(api.call('set_slot_enabled', { uid: slot.uid, enabled: !slot.enabled })) },
    i > 0 ? { label: t('voice.move_left'), onClick: () => done(api.call('move_effect', { uid: slot.uid, index: i - 1 })) } : undefined,
    i < n - 1 ? { label: t('voice.move_right'), onClick: () => done(api.call('move_effect', { uid: slot.uid, index: i + 1 })) } : undefined,
    null,
    { label: t('common.remove'), danger: true, onClick: () => { if (ui.selected === slot.uid) ui.selected = null; done(api.call('remove_effect', { uid: slot.uid })); } },
  ]);
}

function addTile() {
  return h('button.fx-tile.add', { type: 'button', onClick: openEffectPicker }, svg(icons.plus, 22), t('voice.add_effect'));
}

function openEffectPicker() {
  const snap = ditto.state;
  const groups = {};
  for (const e of snap.effects) (groups[e.category] ??= []).push(e);
  const dlg = h(
    'dialog',
    h('h2', t('voice.add_effect')),
    h('div.col', { style: { gap: '16px', maxHeight: '60vh', overflowY: 'auto' } },
      Object.entries(groups).map(([cat, list]) => h('div.col', { style: { gap: '6px' } },
        h('span.label', cat),
        list.map((e) => h('button.picker-row', { type: 'button', onClick: async () => {
          dlg.close();
          const uid = await api.call('add_effect', { effect: e.id });
          ui.selected = uid;
          await ditto.refresh();
          rerender();
        } }, h('span', { style: { fontWeight: 700 } }, e.name), h('span.muted', { style: { fontSize: '13px' } }, e.description), e.author !== 'built-in' ? h('span.chip', t('voice.by_author', { author: e.author })) : null))))),
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '12px' } }, h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.cancel'))),
  );
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

function detailPanel(snap) {
  const i = snap.chain.findIndex((s) => s.uid === ui.selected);
  const slot = snap.chain[i];
  if (!slot) return h('div.empty', snap.chain.length ? t('voice.pick_effect_to_edit_it') : t('voice.this_preset_has_no_effects'));
  const move = async (to) => {
    await api.call('move_effect', { uid: slot.uid, index: to });
    await ditto.refresh();
    rerender();
  };
  return h(
    'div.card.detail', { 'data-part': 'fx-detail' },
    h('div.col', { style: { flex: '1 1 220px', gap: '6px' } },
      h('span.label', slot.category),
      h('h3.display', { style: { margin: 0, fontSize: '26px' } }, slot.name),
      h('span.mono.muted', { style: { fontSize: '12px' } }, `${slot.effect} · v${slot.version} · ${slot.author}${slot.latency_ms > 0.05 ? ` · ${t('voice.adds_latency', { ms: slot.latency_ms.toFixed(1) })}` : ''}`),
      h('p', { style: { margin: '6px 0 0', color: 'var(--text-2)', lineHeight: 1.5 } }, slot.description),
      h('div.row', { style: { marginTop: '10px' } },
        switchEl(slot.enabled, async (on) => { await api.call('set_slot_enabled', { uid: slot.uid, enabled: on }); await ditto.refresh(); rerender(); }, t('voice.effect_on')),
        h('span', { style: { fontSize: '13px' } }, slot.enabled ? t('common.on') : t('common.off')),
        h('span.grow'),
        h('button.btn.icon-btn', { type: 'button', 'aria-label': t('voice.move_left'), disabled: i === 0, onClick: () => move(i - 1) }, svg(icons.left, 16)),
        h('button.btn.icon-btn', { type: 'button', 'aria-label': t('voice.move_right'), disabled: i === snap.chain.length - 1, onClick: () => move(i + 1) }, svg(icons.right, 16)),
        h('button.btn.icon-btn.danger', { type: 'button', 'aria-label': t('voice.remove_effect'), onClick: async () => { await api.call('remove_effect', { uid: slot.uid }); ui.selected = null; await ditto.refresh(); rerender(); } }, svg(icons.trash, 16)))),
    h('div.param-grid', slot.params.map((p) => paramControl(p, p.value, (v) => {
      p.value = v;
      api.call('set_param', { uid: slot.uid, param: p.id, value: v });
      if (!ditto.state.dirty) {
        ditto.state.dirty = true;
      }
    }))),
  );
}

function presetList(snap) {
  const tags = [t('common.all'), t('common.favorites'), ...new Set(snap.presets.flatMap((p) => p.tags))];
  const list = h('ul.preset-list');
  const fill = () => {
    clear(list);
    const q = ui.filter.toLowerCase();
    for (const p of snap.presets) {
      if (q && !p.name.toLowerCase().includes(q)) continue;
      if (ui.tag === 'Favorites' && !p.favorite) continue;
      if (ui.tag !== 'All' && ui.tag !== 'Favorites' && !p.tags.includes(ui.tag)) continue;
      const active = p.id === snap.active_preset;
      const key = ditto.hotkeyFor(`preset.${p.id}`);
      list.append(h('li', h('div.preset-row', { 'aria-current': active ? 'true' : null, onContextmenu: (e) => contextMenu(e, [
        { label: t('common.rename'), onClick: async () => { const n = await prompt(t('voice.rename_preset'), p.name); if (n) { await api.call('update_preset', { id: p.id, name: n }); await ditto.refresh(); rerender(); } } },
        { label: p.favorite ? t('common.remove_from_favorites') : t('common.add_to_favorites'), onClick: async () => { await api.call('update_preset', { id: p.id, favorite: !p.favorite }); await ditto.refresh(); rerender(); } },
        { label: t('voice.copy_as_text_share'), onClick: () => exportPreset(p.id) },
        null,
        { label: t('common.delete'), danger: true, onClick: async () => { if (await confirmBox(t('voice.delete_name_confirm', { name: p.name }), t('voice.preset_file_is_removed_from'))) { await api.call('delete_preset', { id: p.id }); await ditto.refresh(); rerender(); } } },
      ]) },
        h('button.preset-main', { type: 'button', onClick: async () => {
          const r = await api.call('select_preset', { id: p.id });
          if (r?.missing?.length) ditto.toast(t('voice.missing_effects', { names: r.missing.join(', ') }));
          ui.selected = null;
          await ditto.refresh();
          rerender();
        } },
          h('span.dot'),
          h('span.col', { style: { gap: 0, lineHeight: 1.2, alignItems: 'flex-start' } }, h('span', { style: { fontWeight: 600 } }, p.name), h('span.muted', { style: { fontSize: '12px' } }, p.tags.join(' · ') || ' '))),
        h('button.icon-btn.star', { type: 'button', 'aria-label': p.favorite ? t('common.unfavorite') : t('common.favorite'), 'aria-pressed': String(p.favorite), onClick: async () => { await api.call('update_preset', { id: p.id, favorite: !p.favorite }); await ditto.refresh(); rerender(); } }, svg(icons.star, 15)),
        key ? h('span.keycap', key) : null,
        h('button.icon-btn.more', { type: 'button', 'aria-label': t('voice.more_for_name', { name: p.name }), onClick: (e) => presetMenu(p, e.currentTarget) }, '⋯'))));
    }
    if (!list.children.length) list.append(h('li.muted', { style: { padding: '12px' } }, t('voice.no_presets_match')));
  };
  fill();
  return h(
    'aside.card.presets', { 'data-part': 'presets' },
    h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('voice.presets')), h('button.btn.ghost', { type: 'button', onClick: importPreset }, t('common.import'))),
    h('label.search', svg(icons.search, 16), h('input', { type: 'search', placeholder: t('voice.filter_presets'), value: ui.filter, 'aria-label': t('voice.filter_presets'), onInput: (e) => { ui.filter = e.target.value; fill(); } })),
    h('div.row.wrap', { style: { gap: '6px' } }, tags.map((tag) => h('button.chip', { type: 'button', 'aria-pressed': String(ui.tag === tag), onClick: () => { ui.tag = tag; rerender(); } }, tag))),
    list,
  );
}

function presetMenu(p, anchor) {
  const dlg = h('dialog', { style: { maxWidth: '360px' } },
    h('h2', p.name),
    h('div.col',
      h('button.btn', { type: 'button', onClick: async () => { dlg.close(); const n = await prompt(t('voice.rename_preset'), p.name); if (n) { await api.call('update_preset', { id: p.id, name: n }); await ditto.refresh(); rerender(); } } }, t('common.rename')),
      h('button.btn', { type: 'button', onClick: async () => { dlg.close(); ditto.navigate('settings'); setTimeout(() => document.querySelector(`[data-action="preset.${p.id}"]`)?.scrollIntoView({ block: 'center' }), 200); } }, t('voice.set_hotkey')),
      h('button.btn', { type: 'button', onClick: () => { dlg.close(); exportPreset(p.id); } }, t('voice.copy_as_text_share')),
      h('button.btn.danger', { type: 'button', onClick: async () => { dlg.close(); if (await confirmBox(t('voice.delete_name_confirm', { name: p.name }), t('voice.preset_file_is_removed_from'))) { await api.call('delete_preset', { id: p.id }); await ditto.refresh(); rerender(); } } }, t('common.delete'))),
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '12px' } }, h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.close'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

async function importPreset() {
  const text = await prompt(t('voice.paste_shared_preset'), '', '{ "name": … }');
  if (!text) return;
  try {
    await api.call('import_preset', { text });
    ditto.toast(t('voice.preset_imported'));
    await ditto.refresh();
    rerender();
  } catch (e) {
    ditto.toast(t('voice.not_valid_preset_error', { error: e }));
  }
}

/** Buses that can't be vocoded: the voice, previews and the vocoder's own. */
const NO_VOC = new Set(['voice', 'preview', 'vocoder', 'vocoder.music']);
const canFeedVocoder = (b) => !NO_VOC.has(b.id) && !b.id.startsWith('core.');

/** Mixer channel icons; channels from extensions get the puzzle piece. */
const BUS_ICONS = { voice: 'mic', library: 'library', timewarp: 'clock', vocoder: 'wave', 'vocoder.music': 'music', media: 'window', media_yt: 'video', preview: 'eye' };

/** Mixer: one row per channel, with the route names above their buttons. */
export function mixer(snap) {
  const buses = snap.buses;
  if (!buses.length) return h('div.empty', t('voice.mixer_appears_once_audio_is'));
  const routes = [
    { key: 'to_mic', icon: icons.mic, name: t('voice.route_mic'), tip: t('voice.mic_tip'), can: (b) => b.id !== 'preview' },
    { key: 'to_ear', icon: icons.headphones, name: t('voice.route_you'), tip: t('voice.ear_tip') },
    { key: 'to_voc', icon: icons.wave, name: t('voice.route_vocode'), tip: t('voice.voc_tip'), can: canFeedVocoder },
    { key: 'mute', icon: icons.speakerOff, name: t('voice.route_mute'), tip: t('voice.mute_tip'), cls: '.mute' },
  ];
  const row = (b) => {
    const send = () => api.call('set_bus', { id: b.id, state: { gain_db: b.gain_db, mute: b.mute, to_mic: b.to_mic, to_ear: b.to_ear, to_voc: !!b.to_voc } });
    const sendSoon = debounce(send, 40);
    const db = h('span.mix-db.mono', b.gain_db.toFixed(1));
    const fader = mixFader({ value: b.gain_db, min: -60, max: 12, label: t('voice.level_of', { name: b.name }), onInput: (v) => { b.gain_db = v; db.textContent = v.toFixed(1); sendSoon(); } });
    fader.querySelector('.mf-level').dataset.meter = `bus:${b.id}`;
    const toggle = (r) => {
      // Previews never go to the mic, and some channels can't be vocoded.
      if (r.can && !r.can(b)) return h('span', { 'aria-hidden': 'true' });
      return h(`button.route${r.cls ?? ''}`, {
        type: 'button', title: r.tip, 'aria-label': `${b.name}: ${r.name}`, 'aria-pressed': String(!!b[r.key]),
        onClick: async (e) => {
          b[r.key] = !b[r.key];
          e.currentTarget.setAttribute('aria-pressed', String(b[r.key]));
          if (r.key === 'mute') el.classList.toggle('muted', b.mute);
          await send();
        },
      }, svg(r.icon, 16));
    };
    const el = h('div.mix-row', { 'data-bus': b.id, class: b.mute ? 'muted' : '' },
      h('span.mix-name', { title: b.name }, svg(icons[BUS_ICONS[b.id] ?? 'puzzle'], 17), h('span', b.name)),
      fader, db, routes.map(toggle));
    return el;
  };
  // Previews (only you) go last.
  const ordered = [...buses.filter((b) => b.id !== 'preview'), ...buses.filter((b) => b.id === 'preview')];
  return h(
    'div.col', { style: { gap: '10px' }, 'data-part': 'mixer' },
    h('span.label', t('voice.mixer')),
    h('div.mix',
      h('div.mix-row.mix-head', h('span'), h('span'), h('span'), routes.map((r) => h('span', { title: r.tip }, r.name))),
      ordered.map(row)),
    duckRow(snap),
  );
}

/** Ducking: the voice dips on the mic while clips, songs or replays play. */
function duckRow(snap) {
  const d = { enabled: false, depth_db: 10, attack_ms: 15, release_ms: 400, ...(snap.settings?.ducking ?? {}) };
  const send = debounce((patch) => api.call('set_ducking', patch).catch((e) => ditto.toast(String(e))), 60);
  const slider = (key, label, min, max, step, fmt) => {
    const out = h('span.mono.muted', { style: { fontSize: '12px', minWidth: '56px', textAlign: 'right' } }, fmt(d[key]));
    const fill = (v) => `${((v - min) / (max - min)) * 100}%`;
    return h('label.row.duck-slider', { style: { gap: '8px' } },
      h('span.muted', { style: { fontSize: '12px', minWidth: '58px' } }, label),
      h('input', { type: 'range', min, max, step, value: d[key], 'aria-label': label, style: { width: '120px', '--fill': fill(d[key]) }, onInput: (e) => { const v = Number(e.target.value); d[key] = v; out.textContent = fmt(v); e.target.style.setProperty('--fill', fill(v)); send({ [key]: v }); } }),
      out);
  };
  const details = h('div.row.wrap', { style: { gap: '18px', display: d.enabled ? '' : 'none' } },
    slider('depth_db', t('voice.duck_amount'), 0, 30, 1, (v) => `−${v} dB`),
    slider('attack_ms', t('voice.duck_attack'), 1, 200, 1, (v) => `${v} ms`),
    slider('release_ms', t('voice.duck_release'), 50, 2000, 10, (v) => `${v} ms`));
  return h('div.col.duck-row', { style: { gap: '8px' } },
    h('div.row', { style: { justifyContent: 'space-between', gap: '12px' } },
      h('div.col', { style: { gap: 0 } }, h('span', t('voice.duck_title')), h('span.muted', { style: { fontSize: '12px' } }, t('voice.duck_note'))),
      switchEl(d.enabled, async (on) => { d.enabled = on; details.style.display = on ? '' : 'none'; await api.call('set_ducking', { enabled: on }); }, t('voice.duck_title'))),
    details);
}

ditto.registerPage({
  id: 'voice',
  title: t('voice.title'),
  icon: icons.mic,
  section: 'studio',
  order: 0,
  async render(body) {
    const snap = ditto.state;
    if (ui.selected == null || !snap.chain.some((s) => s.uid === ui.selected)) {
      ui.selected = snap.chain.find((s) => s.effect === 'core.pitch')?.uid ?? snap.chain[0]?.uid ?? null;
    }
    let header = presetHeader(snap);
    let mix = mixer(snap);
    const routing = (s) => JSON.stringify([s.bypass, s.buses.map((b) => [b.id, b.to_mic, b.to_ear, b.to_voc, b.mute])]);
    let shown = routing(snap);
    body.append(h('div.voice-layout',
      h('section.col', { style: { flex: '999 1 620px', minWidth: 0, gap: '20px' } },
        header,
        h('div.fx-grid', snap.chain.map(tile), addTile()),
        detailPanel(snap),
        mix),
      presetList(snap)));
    // Hotkeys, the header buttons and other pages change routing and bypass:
    // redraw just those parts (not the level sliders mid-drag).
    ditto.onPageState((s) => {
      const now = routing(s);
      if (now === shown) return;
      shown = now;
      const nh = presetHeader(s);
      header.replaceWith(nh);
      header = nh;
      const nm = mixer(s);
      mix.replaceWith(nm);
      mix = nm;
    });
  },
});

export { fmtValue };
