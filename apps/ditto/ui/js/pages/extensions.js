// Extensions: installed list, permission approval, packs, templates, the
// Effect Builder, and the bridge that runs module extensions in sandboxed frames.

import { t } from '../i18n.js';
import { h, clear, svg, icons, fmtValue } from '../dom.js';
import { switchEl, segmented, confirmBox, prompt, paramControl } from '../controls.js';
import { ditto, rerender } from '../app.js';
import { renderGuide } from '../guide.js';

const api = ditto.api;
const ui = { kind: 'all', data: null, editing: null, sel: 0, dirty: false, guide: null };

/** Opens the extension guide, optionally at a page and heading. */
export function openGuide(page = 'index', anchor = null) {
  ui.guide = { page, anchor };
  ui.editing = null;
  if (ditto.currentPage === 'extensions') rerender();
  else ditto.navigate('extensions');
}
ditto.openGuide = openGuide;

// ---------------------------------------------------------------- module frames

const frames = new Map(); // ext id -> { frame, manifest }
let frameHost = null;
const THEME_VARS = ['--bg', '--surface', '--surface-2', '--surface-3', '--line', '--line-2', '--text', '--text-2', '--muted', '--accent', '--accent-ink', '--info', '--warn', '--danger', '--radius'];

function themeVars() {
  const cs = getComputedStyle(document.documentElement);
  return Object.fromEntries(THEME_VARS.map((k) => [k, cs.getPropertyValue(k).trim()]).filter(([, v]) => v));
}

function extUrl(id, rel = '') {
  // WebView2 maps custom schemes to http://<scheme>.localhost.
  return `http://dext.localhost/${encodeURIComponent(id)}/${rel}`;
}

function post(id, msg) {
  frames.get(id)?.frame.contentWindow?.postMessage({ ditto: 1, ...msg }, '*');
}

function syncFrames(list) {
  if (api.isMock) return;
  if (!frameHost) {
    frameHost = h('div.ext-frames');
    document.body.append(frameHost);
  }
  const active = list.filter((x) => x.active && x.manifest.kind === 'module');
  for (const [id, f] of frames) {
    if (!active.some((x) => x.manifest.id === id)) {
      f.frame.remove();
      frames.delete(id);
      ditto.unregisterPage(`ext.${id}`);
    }
  }
  for (const x of active) {
    const id = x.manifest.id;
    const md = x.manifest.module;
    let f = frames.get(id);
    if (!f) {
      const frame = h('iframe.ext-frame', { sandbox: 'allow-scripts', title: x.manifest.name, src: extUrl(id) });
      frameHost.append(frame);
      f = { frame };
      frames.set(id, f);
    } else {
      // Hot reload after files changed.
      f.frame.src = extUrl(id) + `?t=${Date.now()}`;
    }
    f.manifest = x.manifest;
    ditto.unregisterPage(`ext.${id}`);
    ditto.registerPage({
      id: `ext.${id}`,
      title: md.title || x.manifest.name,
      iconPath: md.icon || null,
      section: 'modules',
      order: 200 + (md.order ?? 0),
      render(body) {
        const slot = h('div.ext-slot', { 'data-part': 'extension-page' });
        body.append(slot);
        const place = () => {
          const r = slot.getBoundingClientRect();
          Object.assign(f.frame.style, { display: 'block', left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
        };
        const ro = new ResizeObserver(place);
        ro.observe(slot);
        window.addEventListener('resize', place);
        requestAnimationFrame(place);
        ditto.onLeave(() => {
          ro.disconnect();
          window.removeEventListener('resize', place);
          f.frame.style.display = 'none';
        });
      },
    });
  }
}

window.addEventListener('message', async (e) => {
  const m = e.data;
  if (!m || m.ditto !== 1) return;
  const entry = [...frames.entries()].find(([, f]) => f.frame.contentWindow === e.source);
  if (!entry) return;
  const [id] = entry;
  if (m.ready) {
    post(id, { event: 'theme', payload: themeVars() });
    return;
  }
  if (m.method == null) return;
  try {
    const result = await api.call('ext_call', { ext: id, method: String(m.method), args: m.args ?? {} });
    post(id, { reply: m.id, result });
  } catch (err) {
    post(id, { reply: m.id, error: String(err?.message ?? err) });
  }
});

api.on('ext:action', (a) => post(a.ext, { event: 'action', payload: { id: a.id, pressed: a.pressed } }));
// Tell every module page when something changed (preset, bypass, mute…); they call 'state' for details.
for (const ev of ['state:changed', 'state:updated']) api.on(ev, () => { for (const id of frames.keys()) post(id, { event: 'state' }); });
api.on('extensions:changed', async () => {
  ui.data = await api.call('ext_list');
  syncFrames(ui.data.extensions);
  if (ditto.currentPage === 'extensions' && !ui.dirty) rerender();
});

export async function loadExtensions() {
  try {
    ui.data = await api.call('ext_list');
    syncFrames(ui.data.extensions);
  } catch (e) {
    console.error(t('extensions.extensions_failed_to_load'), e);
  }
}

// Theme changes reach the frames too.
new MutationObserver(() => {
  for (const id of frames.keys()) post(id, { event: 'theme', payload: themeVars() });
}).observe(document.head, { childList: true, subtree: true, characterData: true });

// ---------------------------------------------------------------- packs

async function installPack(path) {
  let info;
  try {
    info = await api.call('ext_pack_inspect', { path });
  } catch (e) {
    return ditto.toast(String(e));
  }
  const perms = info.extensions.flatMap((x) => x.permissions);
  const dlg = h('dialog', { style: { maxWidth: '520px' } },
    h('h2', t('extensions.install_this_pack')),
    h('p.muted', path.split(/[\\/]/).pop()),
    info.extensions.map((x) => h('div.card', { style: { margin: '8px 0', padding: '12px' } },
      h('div.row', { style: { gap: '8px' } }, h('span.badge', x.kind.toUpperCase()), h('b', x.name), h('span.muted', [`v${x.version}`, x.author ? t('extensions.by_author', { author: x.author }) : null].filter(Boolean).join(' · '))),
      x.description ? h('p', { style: { margin: '6px 0 0' } }, x.description) : null,
      x.permissions.length
        ? h('ul.perm-list', x.permissions.map(([p, text]) => h('li', { class: p === 'network' ? 'warn' : '' }, text)))
        : h('p.muted', { style: { margin: '6px 0 0', fontSize: '12px' } }, x.kind === 'effect' ? t('extensions.runs_in_sandbox_no_files') : t('extensions.needs_no_permissions')))),
    info.effects.length ? h('p', t('extensions.pack_effects', { names: info.effects.join(', ') })) : null,
    info.presets.length ? h('p', t('extensions.pack_presets', { names: info.presets.join(', ') })) : null,
    perms.some(([p]) => p === 'network') ? h('div.notice.warn', t('extensions.one_of_these_can_connect')) : null,
    h('div.row', { style: { justifyContent: 'flex-end', gap: '8px', marginTop: '14px' } },
      h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.cancel')),
      h('button.btn.primary', { type: 'button', onClick: async () => {
        dlg.close();
        try {
          await api.call('ext_pack_install', { path });
          ditto.toast(t('extensions.pack_installed'));
        } catch (e) {
          ditto.toast(String(e));
        }
      } }, perms.length ? t('extensions.allow_and_install') : t('extensions.install'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

api.on('files:dropped', async ({ paths }) => {
  const packs = paths.filter((p) => /\.vxpack$/i.test(p));
  for (const p of packs) await installPack(p);
  const rest = paths.filter((p) => !/\.vxpack$/i.test(p));
  if (!rest.length) return;
  if (ditto.currentPage === 'vocoder') {
    await api.module('vocoder', 'import_paths', { paths: rest }).catch((e) => ditto.toast(String(e)));
  } else {
    const audio = rest.filter((p) => /\.(wav|mp3|ogg|flac)$/i.test(p));
    if (audio.length) {
      // Into the collection you're looking at, if any. The library reports how it went.
      await api.module('library', 'import_paths', { paths: audio, collection: ditto.libraryCollection?.() ?? null }).catch((e) => ditto.toast(String(e)));
    }
  }
});

// ---------------------------------------------------------------- installed list

const KIND_COLOR = { effect: 'var(--accent)', module: '#F2B84B', theme: '#B9A6FF', builder: 'var(--accent)' };

function approveDialog(x) {
  const perms = x.permission_text;
  const dlg = h('dialog', { style: { maxWidth: '480px' } },
    h('h2', t('extensions.turn_on_name', { name: x.manifest.name })),
    h('p.muted', [x.manifest.kind, `v${x.manifest.version}`, x.manifest.author ? t('extensions.by_author', { author: x.manifest.author }) : null].filter(Boolean).join(' · ')),
    perms.length ? [h('p', t('extensions.it_asks_to')), h('ul.perm-list', perms.map((p) => h('li', { class: p.id === 'network' ? 'warn' : '' }, p.text)))] : h('p', x.manifest.kind === 'effect' ? t('extensions.code_effects_run_in_sandbox') : t('extensions.it_needs_no_permissions')),
    h('div.row', { style: { justifyContent: 'flex-end', gap: '8px', marginTop: '14px' } },
      h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('extensions.not_now')),
      h('button.btn.primary', { type: 'button', onClick: async () => { dlg.close(); await api.call('ext_approve', { id: x.manifest.id }); } }, perms.length ? t('extensions.allow') : t('common.turn_on'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

function extCard(x) {
  const m = x.manifest;
  let status = null;
  if (x.error) status = h('div.notice.warn', { style: { fontSize: '12px' } }, x.error);
  else if (!x.approved) status = h('div.row', { style: { gap: '8px' } }, h('span.chip', t('extensions.found_in_your_extensions_folder')), h('button.btn.sm.primary', { type: 'button', onClick: () => approveDialog(x) }, t('extensions.review_and_turn_on')));
  else if (x.new_permissions.length) status = h('div.row', { style: { gap: '8px' } }, h('span.chip', { style: { color: 'var(--warn)' } }, t('extensions.update_wants_more_access')), h('button.btn.sm.primary', { type: 'button', onClick: () => approveDialog(x) }, t('extensions.review')));
  else if (x.tripped) status = h('div.row', { style: { gap: '8px' } }, h('span.chip', { style: { color: 'var(--warn)' } }, t('extensions.bypassed_used_too_much_cpu')), h('button.btn.sm', { type: 'button', onClick: () => api.call('ext_reload') }, t('extensions.reload')));
  return h('article.ext-card', { 'data-part': 'extension-card' },
    h('div.row', { style: { justifyContent: 'space-between' } },
      h('span.row', { style: { gap: '8px' } }, h('span.badge', { style: { color: KIND_COLOR[m.kind] } }, m.kind.toUpperCase()), h('span.mono.muted', { style: { fontSize: '11px' } }, `v${m.version}`)),
      x.approved && !x.error ? switchEl(x.enabled, (on) => api.call('ext_enable', { id: m.id, on }), t('extensions.enable_name', { name: m.name })) : null),
    h('h3', m.name),
    h('p.muted', { style: { margin: 0, fontSize: '13px', minHeight: '2.6em' } }, m.description || t('extensions.no_description')),
    h('div.row.wrap', { style: { gap: '6px' } },
      h('span.chip', m.author ? t('extensions.by_author', { author: m.author }) : t('extensions.unknown_author')),
      m.kind === 'effect' ? h('span.chip', t('extensions.sandboxed')) : null,
      x.permission_text.map((p) => h('span.chip', { class: p.id === 'network' ? 'warn' : '', title: p.text }, p.id))),
    status,
    h('div.row', { style: { gap: '6px', marginTop: 'auto' } },
      h('button.btn.sm', { type: 'button', onClick: () => api.call('open_folder', { path: `extensions/${x.folder}` }) }, svg(icons.folder, 12), ` ${t('extensions.folder')}`),
      h('button.btn.sm', { type: 'button', onClick: () => exportPack({ ids: [m.id], name: m.name }) }, t('extensions.share')),
      h('span.grow'),
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('extensions.remove_name', { name: m.name }), title: t('common.remove'), onClick: async () => { if (await confirmBox(t('extensions.remove_name_confirm', { name: m.name }), t('extensions.its_folder_is_deleted_from'))) await api.call('ext_remove', { id: m.id }).catch((e) => ditto.toast(String(e))); } }, svg(icons.trash, 14))));
}

function builderCard(d) {
  return h('article.ext-card', { 'data-part': 'extension-card' },
    h('div.row', { style: { justifyContent: 'space-between' } }, h('span.badge', { style: { color: KIND_COLOR.builder } }, t('extensions.builder_effect')), h('span.mono.muted', { style: { fontSize: '11px' } }, t('extensions.count_blocks', { count: d.blocks.length }))),
    h('h3', d.name),
    h('p.muted', { style: { margin: 0, fontSize: '13px', minHeight: '2.6em' } }, d.description || d.blocks.map((b) => effectName(b.effect)).join(' → ')),
    h('div.row.wrap', { style: { gap: '6px' } }, h('span.chip', d.author ? t('extensions.by_author', { author: d.author }) : t('extensions.by_you')), h('span.chip', d.category || t('extensions.my_effects'))),
    h('div.row', { style: { gap: '6px', marginTop: 'auto' } },
      h('button.btn.sm.primary', { type: 'button', onClick: () => openBuilder(d) }, t('extensions.edit')),
      h('button.btn.sm', { type: 'button', onClick: () => tryEffect(d.id) }, t('extensions.add_to_my_voice')),
      h('button.btn.sm', { type: 'button', onClick: () => exportPack({ effects: [d.id], name: d.name }) }, t('extensions.share')),
      h('span.grow'),
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('extensions.delete_name', { name: d.name }), title: t('common.delete'), onClick: async () => { if (await confirmBox(t('extensions.delete_name_confirm', { name: d.name }), t('extensions.presets_that_use_it_will'))) await api.call('builder_delete', { id: d.id }).catch((e) => ditto.toast(String(e))); } }, svg(icons.trash, 14))));
}

async function exportPack({ ids = [], effects = [], name }) {
  const path = await api.pick({ save: true, name: `${name}.vxpack`, filter: [t('extensions.ditto_pack'), ['vxpack']] });
  if (!path) return;
  try {
    await api.call('ext_pack_export', { ids, effects, path });
    ditto.toast(t('extensions.pack_saved', { file: path.split(/[\\/]/).pop() }));
  } catch (e) {
    ditto.toast(String(e));
  }
}

async function tryEffect(id) {
  await api.call('add_effect', { effect: id });
  await ditto.refresh();
  ditto.toast(t('extensions.added_to_end_of_your'));
}

async function newTemplate() {
  const dlg = h('dialog', { style: { maxWidth: '520px' } },
    h('h2', t('extensions.new_from_template')),
    h('p.muted', t('extensions.creates_folder_in_your_extensions')),
    h('div.col', { style: { gap: '8px' } },
      [['effect', t('extensions.code_effect'), t('extensions.dsp_in_webassembly_starts_as')],
        ['module', t('extensions.module'), t('extensions.page_in_sidebar_plus_hotkey')],
        ['theme', t('extensions.theme'), t('extensions.css_file_that_restyles_ditto')]].map(([kind, title, text]) => h('button.choice', { type: 'button', onClick: async () => {
        dlg.close();
        const name = await prompt(t('extensions.name_your', { thing: title.toLowerCase() }), '');
        if (!name) return;
        const id = await api.call('ext_template', { kind, name });
        ditto.toast(t('extensions.created_extensions_id', { id }),
          { label: t('extensions.folder'), run: () => api.call('open_folder', { path: `extensions/${id}` }) });
        openGuide({ effect: 'code-effects', module: 'modules', theme: 'themes' }[kind]);
      } }, h('b', title), h('span.muted', text)))),
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '12px' } }, h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.cancel'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

// ---------------------------------------------------------------- effect builder

const effectInfo = (id) => ditto.state.effects.find((e) => e.id === id);
const effectName = (id) => effectInfo(id)?.name ?? id;

function blankDef() {
  return { id: '', name: t('extensions.new_effect'), category: t('extensions.my_effects'), description: '', author: '', version: 1, blocks: [], knobs: [], mods: [] };
}

function openBuilder(def) {
  ui.editing = structuredClone(def ?? blankDef());
  ui.sel = 0;
  ui.dirty = !def;
  rerender();
}

function markDirty() {
  ui.dirty = true;
  const b = document.getElementById('builder-save');
  if (b) b.disabled = false;
  if (ui.preview) sendPreview();
}

// ---------------------------------------------------------------- live preview

/** Puts the unsaved effect on your live voice ('solo' or 'chain'), or takes it off (null). */
async function setPreview(mode) {
  ui.preview = mode;
  if (mode) await sendPreview.now();
  else await api.call('builder_preview_stop').catch(() => {});
  const box = document.getElementById('builder-preview');
  if (box) box.replaceWith(previewControls());
}

const sendPreview = (() => {
  let timer = null;
  const now = async () => {
    clearTimeout(timer);
    if (!ui.preview || !ui.editing?.blocks.length) return;
    try {
      await api.call('builder_preview', { def: ui.editing, solo: ui.preview === 'solo' });
    } catch (e) {
      ditto.toast(t('extensions.cant_preview_error', { error: e }));
    }
  };
  const later = () => {
    clearTimeout(timer);
    timer = setTimeout(now, 150);
  };
  later.now = now;
  return later;
})();

function previewControls() {
  const on = !!ui.preview;
  const hear = ditto.state?.buses.find((b) => b.id === 'voice')?.to_ear;
  return h('div.row.wrap', { id: 'builder-preview', style: { gap: '8px' } },
    h('button.btn', { type: 'button', class: on ? 'toggle-accent' : '', 'aria-pressed': String(on), disabled: !ui.editing.blocks.length, title: t('extensions.hear_your_voice_through_this'), onClick: () => setPreview(on ? null : 'solo') }, svg(on ? icons.stop : icons.play, 12), on ? ` ${t('extensions.stop_preview')}` : ` ${t('extensions.preview')}`),
    on ? segmented([['solo', t('extensions.just_this_effect')], ['chain', t('extensions.after_my_preset')]], ui.preview, (v) => setPreview(v), t('extensions.preview_with')) : null,
    on && !hear ? h('span.muted', { style: { fontSize: '12px' } }, t('extensions.turn_on_hear_myself_to')) : on ? h('span.muted', { style: { fontSize: '12px' } }, t('extensions.others_hear_preview_too')) : null);
}

/** Moves block `from` to `to`, keeping knob and modulator references right. */
function moveBlock(from, to) {
  const d = ui.editing;
  if (to < 0 || to >= d.blocks.length) return;
  const [b] = d.blocks.splice(from, 1);
  d.blocks.splice(to, 0, b);
  const map = (i) => (i === from ? to : from < to && i > from && i <= to ? i - 1 : from > to && i >= to && i < from ? i + 1 : i);
  d.knobs.forEach((k) => (k.block = map(k.block)));
  d.mods.forEach((m) => (m.block = map(m.block)));
  ui.sel = to;
}

function removeBlock(i) {
  const d = ui.editing;
  d.blocks.splice(i, 1);
  d.knobs = d.knobs.filter((k) => k.block !== i).map((k) => ({ ...k, block: k.block > i ? k.block - 1 : k.block }));
  d.mods = d.mods.filter((m) => m.block !== i).map((m) => ({ ...m, block: m.block > i ? m.block - 1 : m.block }));
  ui.sel = Math.max(0, Math.min(ui.sel, d.blocks.length - 1));
}

function palette() {
  const groups = {};
  for (const e of ditto.state.effects) {
    if (e.id === ui.editing.id) continue;
    (groups[e.category] ??= []).push(e);
  }
  const sel = h('select.input', { 'aria-label': t('extensions.add_block'), onChange: (e) => {
    if (!e.target.value) return;
    const info = effectInfo(e.target.value);
    ui.editing.blocks.push({ effect: info.id, params: Object.fromEntries(info.params.map((p) => [p.id, p.default])), wet: 1, enabled: true });
    ui.sel = ui.editing.blocks.length - 1;
    markDirty();
    rerender();
  } },
  h('option', { value: '' }, '+ Add a block…'),
  Object.entries(groups).sort().map(([cat, list]) => h('optgroup', { label: cat }, list.map((e) => h('option', { value: e.id }, e.name)))));
  return sel;
}

function blockNode(b, i) {
  const info = effectInfo(b.effect);
  const summary = info ? info.params.filter((p) => p.primary).slice(0, 2).map((p) => fmtValue(p, b.params[p.id] ?? p.default)).join(' · ') : t('extensions.not_installed');
  return h('button.bnode', { type: 'button', class: [i === ui.sel ? 'on' : '', b.enabled ? '' : 'off', info ? '' : 'missing'].join(' '), onClick: () => { ui.sel = i; rerender(); } },
    h('span.bnode-cat', (info?.category ?? 'missing').toUpperCase()),
    h('b', info?.name ?? b.effect),
    h('span.mono', summary),
    b.wet < 0.999 ? h('span.mono.muted', t('extensions.wet_percent', { percent: Math.round(b.wet * 100) })) : null,
    ui.editing.mods.some((m) => m.block === i) ? h('span.bnode-mod', '∿') : null);
}

function inspector() {
  const d = ui.editing;
  const b = d.blocks[ui.sel];
  if (!b) return h('aside.card.builder-insp', h('p.muted', t('extensions.add_block_from_list_to')));
  const info = effectInfo(b.effect);
  const isKnob = (pid) => d.knobs.some((k) => k.block === ui.sel && k.param === pid);
  return h('aside.card.builder-insp', { 'data-part': 'builder-inspector' },
    h('div.row', { style: { justifyContent: 'space-between' } },
      h('div.col', { style: { gap: '0' } }, h('span.label', info?.category ?? ''), h('h3', { style: { margin: 0 } }, info?.name ?? b.effect)),
      switchEl(b.enabled, (on) => { b.enabled = on; markDirty(); rerender(); }, t('extensions.block_on'))),
    info ? info.params.map((p) => h('div.col', { style: { gap: '4px' } },
      paramControl(p, b.params[p.id] ?? p.default, (v) => { b.params[p.id] = v; markDirty(); }),
      h('label.row.knob-toggle', h('input', { type: 'checkbox', checked: isKnob(p.id), onChange: (e) => {
        if (e.target.checked) d.knobs.push({ block: ui.sel, param: p.id, name: '' });
        else d.knobs = d.knobs.filter((k) => !(k.block === ui.sel && k.param === p.id));
        markDirty();
        rerender();
      } }), h('span', t('extensions.show_as_knob_on_effect'))))) : h('div.notice.warn', t('extensions.this_effect_is_not_installed')),
    paramControl({ type: 'float', name: t('extensions.wet_dry'), min: 0, max: 1, default: 1, unit: '%' }, b.wet, (v) => { b.wet = v; markDirty(); }),
    h('div.row', { style: { gap: '6px' } },
      h('button.btn.sm', { type: 'button', disabled: ui.sel === 0, onClick: () => { moveBlock(ui.sel, ui.sel - 1); markDirty(); rerender(); } }, svg(icons.left, 12), ` ${t('extensions.earlier')}`),
      h('button.btn.sm', { type: 'button', disabled: ui.sel === d.blocks.length - 1, onClick: () => { moveBlock(ui.sel, ui.sel + 1); markDirty(); rerender(); } }, `${t('extensions.later')} `, svg(icons.right, 12)),
      h('span.grow'),
      h('button.btn.sm.danger', { type: 'button', onClick: () => { removeBlock(ui.sel); markDirty(); rerender(); } }, t('common.remove'))));
}

function modsPanel() {
  const d = ui.editing;
  const targets = d.blocks.flatMap((b, i) => (effectInfo(b.effect)?.params ?? []).filter((p) => p.type !== 'bool' && p.type !== 'enum').map((p) => ({ i, p, label: `${i + 1}. ${effectName(b.effect)} · ${p.name}` })));
  return h('section.card', { style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
    h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('extensions.movement_lfos_and_envelopes')),
      h('button.btn.sm', { type: 'button', disabled: !targets.length, onClick: () => { const tgt = targets[0]; d.mods.push({ kind: 'lfo', rate: 0.5, block: tgt.i, param: tgt.p.id, depth: (tgt.p.max - tgt.p.min) * 0.1 }); markDirty(); rerender(); } }, svg(icons.plus, 12), ` ${t('extensions.add')}`)),
    d.mods.length ? d.mods.map((m, mi) => {
      const tgt = targets.find((tgt) => tgt.i === m.block && tgt.p.id === m.param);
      const span = tgt ? tgt.p.max - tgt.p.min : 1;
      return h('div.mod-row',
        segmented([['lfo', t('extensions.lfo')], ['envelope', t('extensions.loudness')]], m.kind, (v) => { m.kind = v; m.rate = v === 'lfo' ? 0.5 : 120; markDirty(); rerender(); }, t('extensions.modulator_type')),
        h('select.input.sm', { 'aria-label': t('extensions.target'), onChange: (e) => { const [i, pid] = e.target.value.split('|'); m.block = Number(i); m.param = pid; markDirty(); rerender(); } },
          targets.map((tgt) => h('option', { value: `${tgt.i}|${tgt.p.id}`, selected: tgt.i === m.block && tgt.p.id === m.param }, tgt.label))),
        m.kind === 'lfo'
          ? paramControl({ type: 'float', name: t('common.speed'), min: 0.05, max: 12, default: 0.5, unit: t('extensions.hz') }, m.rate, (v) => { m.rate = v; markDirty(); })
          : paramControl({ type: 'float', name: t('common.release'), min: 20, max: 1000, default: 120, unit: 'ms' }, m.rate, (v) => { m.rate = v; markDirty(); }),
        paramControl({ type: 'float', name: t('extensions.amount'), min: -span, max: span, default: 0, unit: tgt?.p.unit ?? '' }, m.depth, (v) => { m.depth = v; markDirty(); }),
        h('button.btn.icon-btn', { type: 'button', 'aria-label': t('extensions.remove_modulator'), onClick: () => { d.mods.splice(mi, 1); markDirty(); rerender(); } }, svg(icons.x, 14)));
    }) : h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('extensions.make_setting_move_by_itself')));
}

async function saveBuilder(andTry = false) {
  try {
    if (ui.preview) await setPreview(null);
    const id = await api.call('builder_save', { def: ui.editing });
    ui.editing.id = id;
    ui.dirty = false;
    ditto.toast(t('extensions.saved_name', { name: ui.editing.name }));
    if (andTry) await tryEffect(id);
    rerender();
  } catch (e) {
    ditto.toast(String(e));
  }
}

function builderView() {
  const d = ui.editing;
  return h('div.col', { style: { gap: 'var(--gap)' } },
    h('section.card', { 'data-part': 'effect-builder' },
      h('div.row', { style: { justifyContent: 'space-between', gap: '12px' } },
        h('div.col', { style: { gap: '2px' } }, h('span.label', { style: { color: 'var(--accent)' } }, t('extensions.effect_builder')), h('span.muted', { style: { fontSize: '13px' } }, t('extensions.chain_blocks_together_no_code'))),
        h('div.row', { style: { gap: '6px' } },
          h('button.btn', { type: 'button', onClick: async () => { if (!ui.dirty || (await confirmBox(t('extensions.discard_changes_confirm'), t('extensions.your_edits_to_this_effect')))) { await setPreview(null); ui.editing = null; ui.dirty = false; rerender(); } } }, t('common.close')),
          h('button.btn', { type: 'button', disabled: !d.blocks.length, onClick: () => saveBuilder(true) }, t('extensions.save_and_add_to_my')),
          h('button.btn.primary', { id: 'builder-save', type: 'button', disabled: !ui.dirty, onClick: () => saveBuilder() }, t('extensions.save_effect')))),
      h('div.builder-meta',
        h('label.col', h('span.muted', t('extensions.name')), h('input.input', { value: d.name, 'aria-label': t('extensions.effect_name'), onInput: (e) => { d.name = e.target.value; markDirty(); } })),
        h('label.col', h('span.muted', t('extensions.category')), h('input.input', { value: d.category, 'aria-label': t('extensions.category'), onInput: (e) => { d.category = e.target.value; markDirty(); } })),
        h('label.col', { style: { gridColumn: 'span 2' } }, h('span.muted', t('extensions.description')), h('input.input', { value: d.description, placeholder: t('extensions.what_it_sounds_like'), 'aria-label': t('extensions.description'), onInput: (e) => { d.description = e.target.value; markDirty(); } }))),
      h('div.builder-flow',
        h('span.bnode.io', h('span.bnode-cat', t('extensions.source')), h('b', t('extensions.voice_in'))),
        d.blocks.flatMap((b, i) => [h('span.wire'), blockNode(b, i)]),
        h('span.wire'),
        h('span.bnode.io', h('span.bnode-cat', t('extensions.sink')), h('b', t('extensions.effect_out')))),
      h('div.row', { style: { marginTop: '12px' } }, previewControls()),
      h('div.row', { style: { gap: '8px', marginTop: '10px' } }, palette(),
        d.knobs.length ? h('span.muted', { style: { fontSize: '12px' } }, t('extensions.knobs_list', { names: d.knobs.map((k) => effectInfo(d.blocks[k.block]?.effect)?.params.find((p) => p.id === k.param)?.name ?? k.param).join(', ') })) : h('span.muted', { style: { fontSize: '12px' } }, t('extensions.tick_show_as_knob_on')))),
    h('div.builder-grid', modsPanel(), inspector()));
}

// ---------------------------------------------------------------- page

ditto.registerPage({
  id: 'extensions',
  title: t('extensions.title'),
  icon: icons.puzzle,
  section: 'bottom',
  order: 900,
  async render(body) {
    if (ui.guide) {
      await renderGuide(body, ui.guide, { onClose: () => { ui.guide = null; rerender(); } });
      return;
    }
    ui.data = await api.call('ext_list');
    if (ui.editing) {
      body.append(builderView());
      if (ui.preview) sendPreview();
      ditto.onLeave(() => {
        if (ui.preview && ditto.currentPage !== 'extensions') setPreview(null);
      });
      return;
    }
    const { extensions, builder } = ui.data;
    const counts = { all: extensions.length + builder.length, builder: builder.length, effect: 0, module: 0, theme: 0 };
    for (const x of extensions) counts[x.manifest.kind] = (counts[x.manifest.kind] ?? 0) + 1;
    const shown = ui.kind === 'all' ? extensions : extensions.filter((x) => x.manifest.kind === ui.kind);
    const shownBuilder = ui.kind === 'all' || ui.kind === 'builder' ? builder : [];
    const pending = extensions.filter((x) => !x.approved && !x.error);
    body.append(...[
      h('div.row', { style: { justifyContent: 'space-between', marginBottom: '16px', gap: '12px', flexWrap: 'wrap' } },
        h('span.muted', { style: { flex: '1 1 280px', minWidth: 0 } }, t('extensions.effects_modules_and_themes_you')),
        h('div.row', { style: { gap: '6px', flexWrap: 'wrap' } },
          h('button.btn', { type: 'button', 'data-part': 'ext-guide', onClick: () => openGuide() }, t('extensions.guide')),
          h('button.btn', { type: 'button', onClick: () => api.call('open_folder', { path: 'extensions' }) }, svg(icons.folder, 14), ` ${t('extensions.open_extensions_folder')}`),
          h('button.btn', { type: 'button', 'data-part': 'ext-template', onClick: newTemplate }, t('extensions.new_from_template')),
          h('button.btn', { type: 'button', onClick: async () => { const p = await api.pick({ filter: [t('extensions.ditto_pack'), ['vxpack']] }); if (p) installPack(p); } }, t('extensions.install_vxpack')),
          h('button.btn.primary', { type: 'button', 'data-part': 'ext-build', onClick: () => openBuilder(null) }, svg(icons.plus, 14), ` ${t('extensions.build_effect')}`))),
      pending.length ? h('div.notice', { style: { marginBottom: '12px' } }, t('extensions.pending_review', { count: pending.length })) : null,
      h('div.row', { style: { marginBottom: '12px' } }, segmented([['all', t('common.all')], ['builder', t('extensions.built_here')], ['effect', t('extensions.code_effects')], ['module', t('extensions.modules')], ['theme', t('extensions.themes')]].map(([k, l]) => [k, counts[k] ? `${l} · ${counts[k]}` : l]), ui.kind, (v) => { ui.kind = v; rerender(); }, t('extensions.filter'))),
      shown.length + shownBuilder.length
        ? h('div.ext-grid', shownBuilder.map(builderCard), shown.map(extCard))
        : h('div.empty', t('extensions.nothing_here_yet_build_effect')),
      h('p.muted', { style: { fontSize: '12px', marginTop: '16px' } }, t('extensions.drop_vxpack_anywhere_on_ditto')),
    ].filter(Boolean));
  },
});
