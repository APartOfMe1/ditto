// App shell: page registry, navigation rail, status header, toasts, themes.
// Pages (built-in and extension) register with ditto.registerPage().

import * as api from './api.js';
import { h, clear, svg, icons } from './dom.js';
import { ledMeter, toDb, contextMenu } from './controls.js';
import { t } from './i18n.js';

const pages = [];
const settingsSections = [];
const state = { snap: null, meters: null, page: null };
const pageCleanup = [];

export const ditto = {
  api,
  h,
  svg,
  icons,
  get state() {
    return state.snap;
  },
  get meters() {
    return state.meters;
  },
  registerPage(page) {
    pages.push({ section: 'modules', order: 100, ...page });
    pages.sort((a, b) => a.order - b.order);
    if (state.snap) renderRail();
  },
  unregisterPage(id) {
    const i = pages.findIndex((p) => p.id === id);
    if (i >= 0) pages.splice(i, 1);
    if (state.snap) renderRail();
  },
  get currentPage() {
    return state.page;
  },
  /** Runs `fn` when the user leaves the current page. */
  onLeave(fn) {
    pageCleanup.push(fn);
  },
  navigate(id) {
    location.hash = id;
  },
  async refresh() {
    state.snap = await api.call('get_state');
    for (const cb of stateListeners) cb(state.snap);
    renderRail();
    renderStatus();
    return state.snap;
  },
  /** Redraws the nav rail (e.g. after a page's count changed). */
  refreshRail() {
    renderRail();
  },
  onState(cb) {
    stateListeners.add(cb);
    return () => stateListeners.delete(cb);
  },
  /** Like onState, but unsubscribed automatically when the page changes. */
  onPageState(cb) {
    pageCleanup.push(ditto.onState(cb));
  },
  /** Like api.on, but unsubscribed automatically when the page changes. */
  onPage(event, cb) {
    pageCleanup.push(api.on(event, cb));
  },
  /** Adds a section to the Settings page: { id, title, order, render(box) }. */
  registerSettings(section) {
    settingsSections.push({ order: 100, ...section });
    settingsSections.sort((a, b) => a.order - b.order);
  },
  get settingsSections() {
    return settingsSections;
  },
  toast,
  t,
  routeNotice,
  hotkeyFor(action) {
    return state.snap?.settings.hotkeys.find((b) => b.action === action)?.chord ?? null;
  },
};
window.ditto = ditto;
const stateListeners = new Set();

/** A short message; `action` ({ label, run }) adds a button and keeps it up longer. */
export function toast(message, action) {
  const el = h('div.toast', { role: 'status' }, String(message),
    action && h('button.btn.sm', { type: 'button', onClick: () => { el.remove(); action.run(); } }, action.label));
  document.getElementById('toasts').append(el);
  setTimeout(() => el.remove(), action ? 6000 : 2600);
}

/**
 * A notice that stays up to date with the mixer: warns when a module's bus is
 * muted or isn't routed to the mic / your ears, with one-click fixes.
 * `want` lists what matters: ['mic', 'ear'].
 */
function routeNotice(busId, what, want = ['mic', 'ear']) {
  const box = h('div', { 'data-part': 'route-notice' });
  const draw = (snap) => {
    clear(box);
    const b = snap?.buses.find((x) => x.id === busId);
    if (!b) return;
    const fix = (label, patch) => h('button.btn.sm', { type: 'button', onClick: async () => { await api.call('set_bus', { id: busId, state: { gain_db: b.gain_db, mute: b.mute, to_mic: b.to_mic, to_ear: b.to_ear, to_voc: !!b.to_voc, ...patch } }); } }, label);
    let msg = null;
    let actions = [];
    if (b.mute) {
      msg = t('app.name_channel_is_muted_in', { name: b.name, what });
      actions = [fix(t('app.unmute'), { mute: false })];
    } else if (want.includes('mic') && want.includes('ear') && !b.to_mic && !b.to_ear) {
      msg = t('app.name_channel_isnt_sent_anywhere', { name: b.name, what });
      actions = [fix(t('app.send_to_mic_and_me'), { to_mic: true, to_ear: true })];
    } else if (want.includes('ear') && !b.to_ear) {
      msg = t('app.you_wont_hear_what_yourself', { what, name: b.name });
      actions = [fix(t('app.let_me_hear_it_too'), { to_ear: true })];
    } else if (want.includes('mic') && !b.to_mic) {
      msg = t('app.others_wont_hear_what_name', { what, name: b.name });
      actions = [fix(t('app.send_to_mic_too'), { to_mic: true })];
    }
    if (msg) box.append(h('div.notice.warn.row.wrap', { style: { gap: '10px', marginBottom: '14px' } }, h('span.grow', msg), actions, h('button.btn.sm.ghost', { type: 'button', onClick: () => ditto.navigate('voice') }, t('app.open_mixer'))));
  };
  draw(state.snap);
  ditto.onPageState(draw);
  return box;
}

// ---------------------------------------------------------------- rail

/** Below this width the sidebar shows only icons. Keep in step with app.css. */
ditto.narrow = matchMedia('(max-width: 1240px)');
ditto.narrow.addEventListener('change', () => renderRail());

function navItem(p) {
  return h(
    'button.nav-item',
    { type: 'button', 'aria-current': state.page === p.id ? 'page' : null, onClick: () => ditto.navigate(p.id), 'data-part': 'nav-item', 'aria-label': p.title, title: ditto.narrow.matches ? p.title : null },
    p.iconPath ? svg(`<path d="${p.iconPath.replace(/"/g, '')}"/>`) : svg(p.icon ?? icons.puzzle),
    h('span.nav-name', p.title),
    p.count ? h('span.count', p.count()) : null,
  );
}


function renderRail() {
  const rail = clear(document.getElementById('rail'));
  const group = (label, list) => (list.length ? h('div.nav-group', label ? h('span.label', label) : null, list.map(navItem)) : null);
  const brand = h(
    'div.brand',
    h('span', {
      html: '<svg width="30" height="30" viewBox="0 0 28 28" aria-hidden="true"><rect x="0.5" y="0.5" width="27" height="27" rx="7" fill="var(--accent)"/><path d="M6 14h2M10 9v10M14 6v16M18 10v8M22 13v2" stroke="var(--accent-ink)" stroke-width="2.2" stroke-linecap="round"/></svg>',
      style: { display: 'inline-flex' },
    }),
    h('span.brand-name', 'Ditto'),
  );
  const parts = [
    brand,
    group(t('app.studio'), pages.filter((p) => p.section === 'studio')),
    group(t('app.modules'), pages.filter((p) => p.section === 'modules')),
    h(
      'div.rail-foot',
      pages.filter((p) => p.section === 'bottom').map(navItem),
    ),
  ];
  rail.append(...parts.filter(Boolean));
}

// ---------------------------------------------------------------- header status

const status = {};

function statusCluster() {
  const snap = state.snap;
  status.inMeter = ledMeter();
  status.latency = h('span.mono.readout.head-latency', { style: { color: 'var(--accent)', fontSize: '12px' } }, '—');
  const ear = snap.buses.find((b) => b.id === 'voice');
  const hear = h('button.btn', {
    type: 'button',
    'data-part': 'hear-myself',
    'aria-pressed': String(!!ear?.to_ear),
    class: ear?.to_ear ? 'toggle-accent' : '',
    title: t('app.hear_your_processed_voice_in'),
    onClick: async () => {
      if (!ear) return;
      await api.call('set_bus', { id: 'voice', state: { ...ear, to_ear: !ear.to_ear } });
      ditto.refresh();
    },
  }, t('app.hear_myself'));
  const key = ditto.hotkeyFor('voice.bypass');
  const bypass = h('button.btn', {
    type: 'button',
    'data-part': 'clean-voice',
    'aria-pressed': String(snap.bypass),
    class: snap.bypass ? 'toggle-warn' : '',
    title: `${t('app.clean_voice_tip')}${key ? ` ${t('app.hotkey_hint', { key })}` : ''}`,
    onClick: async () => {
      await api.call('set_bypass', { on: !snap.bypass });
      ditto.refresh();
    },
  }, t('app.clean_voice'));
  const allKey = ditto.hotkeyFor('app.mute_all');
  const muteAll = h('button.btn.mute-all', {
    type: 'button',
    'data-part': 'mute-all',
    'aria-pressed': String(!!snap.silenced),
    'aria-label': snap.silenced ? t('app.unmute_all') : t('app.mute_all'),
    title: `${snap.silenced ? t('app.unmute_all_tip') : t('app.mute_all_tip')}${allKey ? ` ${t('app.hotkey_hint', { key: allKey })}` : ''}`,
    onClick: async () => {
      await api.call('set_silenced', { on: !snap.silenced });
      ditto.refresh();
    },
  }, svg(snap.silenced ? icons.speakerOff : icons.speaker, 18), snap.silenced ? t('app.all_muted') : null);
  const e = snap.engine;
  return h(
    'div.status',
    { 'data-part': 'status' },
    snap.muted ? h('span.pill', { style: { color: 'var(--danger)', borderColor: 'var(--danger)' } }, h('span.k', t('app.mic_muted'))) : null,
    h('button.pill.pick', { type: 'button', 'data-part': 'device-in', title: e.input ? t('app.input_click_to_change', { input: e.input }) : t('app.pick_microphone'), 'aria-haspopup': 'menu', onClick: (ev) => devicePicker(ev, 'in') }, h('span.k', t('app.in')), h('span.v', shortName(e.input) || '—'), status.inMeter, h('span.caret', '▾')),
    h('span.status-arrow', { 'aria-hidden': 'true' }, svg(icons.arrow, 16)),
    h('button.pill.pick', { type: 'button', 'data-part': 'device-out', title: e.send ? t('app.send_click_to_change', { send: e.send }) : t('app.no_virtual_cable'), 'aria-haspopup': 'menu', onClick: (ev) => devicePicker(ev, 'out') }, h('span.k', t('app.out')), h('span.v', shortName(e.send) || t('app.no_device')), status.latency, h('span.caret', '▾')),
    hear,
    bypass,
    muteAll,
  );
}

/** Quick device switching from the header pills. */
async function devicePicker(ev, which) {
  const anchor = { type: 'click', currentTarget: ev.currentTarget, preventDefault() {}, stopPropagation() {} };
  const [devices, snap] = [await api.call('list_devices'), state.snap];
  const a = structuredClone(snap.settings.audio);
  const set = (patch) => async () => {
    const r = await api.call('set_audio', { audio: { ...a, ...patch } });
    toast(r.ok ? t('app.audio_restarted') : t('app.audio_error_error', { error: r.error }));
    ditto.refresh();
  };
  const isCable = (n) => /CABLE|VB-Audio|Voicemeeter/i.test(n);
  const row = (d, cur, key) => ({ label: shortName(d.name) + (d.default ? ` ${t('app.default')}` : ''), checked: d.name === cur, onClick: set({ [key]: d.name }) });
  if (which === 'in') {
    contextMenu(anchor, [
      { header: t('app.microphone') },
      { label: t('app.windows_default_mic'), checked: !a.input, onClick: set({ input: null }) },
      ...devices.inputs.filter((d) => !/CABLE Output/i.test(d.name)).map((d) => row(d, a.input, 'input')),
      null,
      { label: t('app.all_audio_settings'), onClick: () => ditto.navigate('settings') },
    ]);
  } else {
    contextMenu(anchor, [
      { header: t('app.others_hear_virtual_cable') },
      ...devices.outputs.filter((d) => isCable(d.name) || d.name === a.send).map((d) => row(d, a.send, 'send')),
      { header: t('app.you_hear_headphones') },
      { label: t('app.windows_default_output'), checked: !a.monitor, onClick: set({ monitor: null, monitor_enabled: true }) },
      ...devices.outputs.filter((d) => !isCable(d.name)).map((d) => ({ ...row(d, a.monitor, 'monitor'), onClick: set({ monitor: d.name, monitor_enabled: true }) })),
      null,
      { label: t('app.all_audio_settings'), onClick: () => ditto.navigate('settings') },
    ]);
  }
}

export function shortName(n) {
  if (!n) return '';
  const m = n.match(/^(?:Microphone|Speakers|Headphones|Headset)\s*\((.*)\)$/);
  return (m ? m[1] : n).replace(/\s*\(VB-Audio Virtual Cable\)/, '');
}

/** Swaps the header's status cluster for a fresh one (after state changes). */
function renderStatus() {
  const old = document.querySelector('#page > .page-head > .status');
  if (old && state.snap) old.replaceWith(statusCluster());
}

// A slider's fill follows its handle while you drag it.
document.addEventListener('input', (e) => {
  const el = e.target;
  if (el.type !== 'range' || !el.style.getPropertyValue('--fill')) return;
  el.style.setProperty('--fill', `${((el.value - el.min) / (el.max - el.min)) * 100}%`);
});

/** Writes text only when it changed, so idle readouts cost no layout. */
function setText(el, text) {
  if (el && el.textContent !== text) el.textContent = text;
}

function updateMeters(m) {
  state.meters = m;
  status.inMeter?.set(m.input);
  const lat = m.latency_ms?.mic ?? m.latency_ms?.ear;
  const stats = {
    latency: lat ? t('app.lat_ms', { lat: lat.toFixed(1) }) : '—',
    rate: state.snap?.engine.sample_rate ? `${state.snap.engine.sample_rate / 1000} kHz` : '—',
    dropouts: String(m.underruns ?? 0),
    cpu: m.cpu_percent != null ? t('app.cpu_percent', { pct: m.cpu_percent.toFixed(1) }) : '—',
  };
  setText(status.latency, stats.latency);
  // Any element can show a live stat with data-stat="latency|rate|dropouts|cpu".
  for (const el of document.querySelectorAll('[data-stat]')) setText(el, stats[el.dataset.stat] ?? '—');
  for (const el of document.querySelectorAll('[data-meter]')) {
    const k = el.dataset.meter;
    const v = k.startsWith('bus:') ? m.buses?.[k.slice(4)] : m[k];
    if (v == null) continue;
    if (el.set) el.set(v);
    else el.style.setProperty('--level', `${Math.max(0, Math.min(100, ((toDb(v) + 60) / 60) * 100))}%`);
  }
}

// ---------------------------------------------------------------- pages

async function show(id) {
  const page = pages.find((p) => p.id === id) ?? pages[0];
  state.page = page.id;
  while (pageCleanup.length) pageCleanup.pop()();
  renderRail();
  const main = clear(document.getElementById('page'));
  main.dataset.page = page.id;
  const head = h('header.page-head', h('h1', page.title));
  const body = h('div.page-body');
  main.append(head, body);
  if (page.headerExtras) head.append(await page.headerExtras());
  if (page.showStatus !== false) head.append(statusCluster());
  try {
    await page.render(body, ditto);
  } catch (e) {
    console.error(e);
    body.append(h('div.notice.warn', t('app.page_failed', { error: e.message ?? e })));
  }
}

export async function rerender() {
  await show(state.page);
}

// ---------------------------------------------------------------- themes

export async function applyTheme(name) {
  const css = name && name !== 'studio' ? await api.call('theme_css', { name }) : '';
  let el = document.getElementById('theme-css');
  if (!el) {
    el = h('style', { id: 'theme-css' });
    document.head.append(el);
  }
  el.textContent = css;
}

// ---------------------------------------------------------------- diagnostics

/** DITTO_DIAG=1: logs elements that change size, and the page's scroll metrics. */
function startDiag() {
  const name = (el) => `${el.tagName.toLowerCase()}${el.id ? '#' + el.id : ''}${el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/).join('.') : ''}`;
  const last = new WeakMap();
  const ro = new ResizeObserver((entries) => {
    for (const e of entries) {
      const r = e.target.getBoundingClientRect();
      const key = `${r.width.toFixed(2)}x${r.height.toFixed(2)}`;
      const prev = last.get(e.target);
      last.set(e.target, key);
      if (prev && prev !== key) api.call('diag', { msg: `resize ${name(e.target)} ${prev} -> ${key} "${(e.target.textContent || '').slice(0, 30)}"` });
    }
  });
  const watch = () => document.querySelectorAll('#app *').forEach((el) => ro.observe(el));
  watch();
  setInterval(watch, 2000);
  let prev = '';
  setInterval(() => {
    const b = document.querySelector('.page-body');
    if (!b) return;
    const m = `scrollTop=${b.scrollTop.toFixed(2)} scrollH=${b.scrollHeight} clientH=${b.clientHeight} dpr=${devicePixelRatio} win=${innerWidth}x${innerHeight}`;
    if (m !== prev) api.call('diag', { msg: m });
    prev = m;
  }, 50);
  window.__diagScroll = () => { const b = document.querySelector('.page-body'); b.scrollTop = 1e6; };
  setTimeout(() => { window.__diagScroll(); api.call('diag', { msg: '--- scrolled to bottom; nothing should change from here ---' }); }, 4000);
}

// ---------------------------------------------------------------- boot

// The WebView's own right-click menu (back, reload, inspect…) isn't useful
// here. Text fields keep it for cut/copy/paste; pages add their own menus.
document.addEventListener('contextmenu', (e) => {
  if (!e.defaultPrevented && !e.target.closest('input, textarea, [contenteditable="true"]')) e.preventDefault();
});

export async function boot() {
  await ditto.refresh();
  await applyTheme(state.snap.settings.appearance.theme);
  api.on('meters', updateMeters);
  api.on('toast', (p) => toast(p.message));
  api.on('state:updated', () => ditto.refresh());
  api.on('state:changed', async () => {
    await ditto.refresh();
    rerender();
  });
  window.addEventListener('hashchange', () => show(location.hash.slice(1)));
  for (const w of state.snap.engine.warnings ?? []) toast(w);
  if (state.snap.engine.error) toast(t('app.audio_isnt_running_error', { error: state.snap.engine.error }));
  await show(location.hash.slice(1) || 'voice');
  if (await api.call('diag_enabled').catch(() => false)) startDiag();
  if (!state.snap.settings.tour_done) ditto.welcome?.();
  if (api.isMock) {
    // Fake meters so the UI can be checked in a browser.
    setInterval(() => updateMeters({ input: Math.random() * 0.5, mic: 0.2, ear: 0.1, buses: { voice: Math.random() * 0.4 }, latency_ms: { mic: 40 + Math.random() * 80 }, underruns: Math.floor(Math.random() * 1200), cpu_percent: 1.5 + Math.random() }), 100);
  }
}
