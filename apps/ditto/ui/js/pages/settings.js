// Settings: audio devices, hotkeys, storage, appearance, app behaviour.

import { t, tx } from '../i18n.js';
import { h, clear, svg, icons, debounce } from '../dom.js';
import { switchEl, prompt, captureHotkey, segmented } from '../controls.js';
import { ditto, rerender, applyTheme, shortName } from '../app.js';
import { openChangelog, installUpdate, showUpdateNotes, statusText } from '../update.js';

const api = ditto.api;
const ui = { section: 'audio', capturing: null, goTo: null, find: '', presetsOpen: false };

/** Opens Settings at a section, scrolled to one hotkey if `action` is given. */
ditto.openSettings = (section, action = null) => {
  ui.section = section;
  ui.goTo = action;
  if (action) ui.find = '';
  if (action?.startsWith('preset.')) ui.presetsOpen = true;
  if (ditto.currentPage === 'settings') rerender();
  else ditto.navigate('settings');
};

const SECTIONS = [
  ['audio', t('settings.audio')],
  ['hotkeys', t('settings.hotkeys')],
  ['storage', t('settings.storage_and_browser')],
  ['appearance', t('settings.appearance')],
  ['app', t('settings.app_startup')],
];

function deviceSelect(label, list, value, auto, onChange) {
  const sel = h('select.input', { 'aria-label': label, style: { width: '100%' }, onChange: (e) => onChange(e.target.value || null) },
    h('option', { value: '' }, auto),
    list.map((d) => h('option', { value: d.name, selected: d.name === value }, d.name + (d.default ? `  ${t('settings.windows_default')}` : ''))));
  return h('label.col', { style: { gap: '6px' } }, h('span.muted', { style: { fontSize: '12px' } }, label), sel);
}

async function audioSection(box, snap) {
  const devices = await api.call('list_devices');
  const a = structuredClone(snap.settings.audio);
  const apply = async () => {
    const r = await api.call('set_audio', { audio: a });
    ditto.toast(r.ok ? t('settings.audio_restarted') : t('settings.audio_error_error', { error: r.error }));
    await ditto.refresh();
    rerender();
  };
  const e = snap.engine;
  const cableFound = devices.outputs.some((d) => /CABLE Input/i.test(d.name));
  box.append(
    h('div.card.col', { style: { gap: '14px' } },
      h('h2', t('settings.audio')),
      deviceSelect(t('settings.microphone'), devices.inputs, a.input, t('settings.windows_default_mic'), (v) => { a.input = v; apply(); }),
      deviceSelect(t('settings.send_to_what_others_hear'), devices.outputs, a.send, t('settings.cable_input_vb_audio'), (v) => { a.send = v; apply(); }),
      deviceSelect(t('settings.monitor_what_you_hear'), devices.outputs, a.monitor, t('settings.windows_default_output'), (v) => { a.monitor = v; apply(); }),
      h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('settings.monitoring_device_on')), switchEl(a.monitor_enabled, (on) => { a.monitor_enabled = on; apply(); }, t('settings.monitoring_device_on'))),
      h('label.row', { style: { justifyContent: 'space-between', gap: '16px' } },
        h('span.col', { style: { gap: '2px' } }, h('span', t('settings.low_latency')), h('span.muted', { style: { fontSize: '12px' } }, t('settings.low_latency_note'))),
        switchEl(!!a.low_latency, (on) => { a.low_latency = on; apply(); }, t('settings.low_latency'))),
      a.low_latency
        ? h('label.row', { style: { justifyContent: 'space-between', gap: '16px' } },
            h('span.col', { style: { gap: '2px' } }, h('span', t('settings.exclusive_mic')), h('span.muted', { style: { fontSize: '12px' } }, t('settings.exclusive_mic_note'))),
            switchEl(!!a.exclusive_mic, (on) => { a.exclusive_mic = on; apply(); }, t('settings.exclusive_mic')))
        : null,
      a.low_latency && e.running && e.backend?.fallback ? h('div.notice.warn', t('settings.low_latency_fell_back', { error: e.backend.fallback })) : null,
      cableFound
        ? h('div.notice', svg(icons.check, 16), h('span', tx('settings.cable_found')))
        : h('div.notice.warn', t('settings.vb_audio_cable_is_not')),
      e.running
        ? h('div.row.wrap', { style: { gap: '24px' } },
            stat(t('settings.running_at'), `${e.sample_rate / 1000} kHz`),
            stat(t('settings.latency'), h('span.readout', { 'data-stat': 'latency' }, '…')),
            stat(t('settings.input'), shortName(e.input)))
        : h('div.notice.warn', (e.error ? t('settings.audio_not_running_error', { error: e.error }) : t('settings.audio_not_running'))),
      h('div.row', h('button.btn', { type: 'button', onClick: async () => { const r = await api.call('restart_audio'); ditto.toast(r.ok ? t('settings.audio_restarted') : r.error); await ditto.refresh(); rerender(); } }, t('settings.restart_audio')))),
  );
}

function stat(label, value) {
  return h('div.col', { style: { gap: '2px' } }, h('span.muted', { style: { fontSize: '12px' } }, label), h('span.mono', { style: { fontSize: '16px' } }, value));
}

function hotkeyRow(a) {
  const chord = ditto.hotkeyFor(a.id);
  const capturing = ui.capturing === a.id;
  return h('div.hotkey-row', { 'data-action': a.id },
    h('span.grow', a.name, a.hold ? h('span.chip', { style: { marginLeft: '8px' } }, t('settings.hold_chip')) : null),
    capturing ? h('span.keycap', { style: { borderColor: 'var(--accent)', color: 'var(--accent)' } }, t('common.press_keys')) : chord ? h('span.keycap', chord) : h('span.muted', { style: { fontSize: '12px' } }, t('common.no_key')),
    h('button.btn.sm', { type: 'button', onClick: () => startCapture(a.id) }, capturing ? t('common.cancel') : chord ? t('common.change') : t('common.set')),
    chord ? h('button.btn.sm.icon-btn', { type: 'button', 'aria-label': t('settings.clear_hotkey_for_name', { name: a.name }), onClick: async () => { await api.call('bind', { action: a.id, chord: null }); await ditto.refresh(); rerender(); } }, svg(icons.x, 14)) : null);
}

function hotkeySection(box, snap) {
  const groups = {};
  for (const a of snap.actions) (groups[a.module] ??= []).push(a);
  const results = h('div.col', { style: { gap: '14px' } });
  const fill = () => {
    clear(results);
    const q = ui.find.trim().toLowerCase();
    for (const [mod, all] of Object.entries(groups)) {
      const list = q ? all.filter((a) => `${a.name} ${mod} ${ditto.hotkeyFor(a.id) ?? ''}`.toLowerCase().includes(q)) : all;
      if (!list.length) continue;
      // There's a row for every preset, so they stay folded until you want them.
      const presets = q ? [] : list.filter((a) => a.id.startsWith('preset.'));
      results.append(h('span.label', { style: { marginTop: '6px' } }, mod), ...list.filter((a) => !presets.includes(a)).map(hotkeyRow));
      if (presets.length) results.append(h('details.more', { open: ui.presetsOpen, onToggle: (e) => { ui.presetsOpen = e.currentTarget.open; } },
        h('summary', svg(icons.right, 14), h('span.label', t('voice.presets')), h('span.muted', t('settings.set_of_count_have_hotkey', { set: presets.filter((a) => ditto.hotkeyFor(a.id)).length, count: presets.length }))),
        h('div.col', { style: { gap: '14px' } }, presets.map(hotkeyRow))));
    }
    if (!results.children.length) results.append(h('p.muted', { style: { margin: 0 } }, t('settings.no_hotkeys_match')));
  };
  fill();
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.hotkeys')),
    h('p.muted', { style: { margin: 0 } }, t('settings.hotkeys_work_everywhere_even_inside')),
    h('label.search', svg(icons.search, 16), h('input', { type: 'search', placeholder: t('settings.find_hotkey'), value: ui.find, 'aria-label': t('settings.find_hotkey'), onInput: (e) => { ui.find = e.target.value; fill(); } })),
    results));
}

async function startCapture(action) {
  if (ui.capturing === action) return; // Esc or a click elsewhere cancels
  ui.capturing = action;
  rerender();
  const chord = await captureHotkey();
  ui.capturing = null;
  if (chord) {
    await api.call('bind', { action, chord });
    ditto.toast(t('settings.chord_bound', { chord }));
    await ditto.refresh();
  }
  rerender();
}

async function storageSection(box, snap) {
  const usage = await api.call('storage_usage');
  const total = usage.reduce((a, [, b]) => a + b, 0) || 1;
  const fmt = (b) => (b > 1e9 ? `${(b / 1e9).toFixed(1)} GB` : b > 1e6 ? `${(b / 1e6).toFixed(0)} MB` : `${Math.round(b / 1e3)} KB`);
  const colors = ['var(--accent)', 'var(--info)', 'var(--warn)', 'var(--text)', 'var(--danger)', 'var(--accent-soft)', 'var(--muted)', 'var(--line-3)'];
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.storage')),
    h('label.col', { style: { gap: '6px' } }, h('span.muted', { style: { fontSize: '12px' } }, t('settings.data_folder_everything_ditto_keeps')),
      h('div.row', h('input.input.mono.grow', { value: snap.data_dir, readOnly: true, 'aria-label': t('settings.data_folder') }),
        h('button.btn', { type: 'button', onClick: () => api.call('open_folder') }, t('settings.open')),
        h('button.btn', { type: 'button', onClick: async () => {
          const p = await prompt(t('settings.move_data_folder_to'), snap.data_dir);
          if (!p || p === snap.data_dir) return;
          try {
            await api.call('relocate_data', { path: p });
            ditto.toast(t('settings.data_copied_restart_ditto_to'));
          } catch (e) {
            ditto.toast(t('settings.move_failed_error', { error: e }));
          }
        } }, t('settings.move')))),
    h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('settings.ditto_is_portable_no_installer')),
    h('div.usage-bar', usage.filter(([, b]) => b > 0).map(([, b], i) => h('span', { style: { flex: String(b / total), background: colors[i % colors.length] } }))),
    h('div.usage-legend', usage.map(([n, b], i) => h('span', h('i', { style: { background: colors[i % colors.length] } }), `${n} ${fmt(b)}`)))));
  // Cards other pages add here (the built-in browser's sign-ins).
  for (const card of ditto.storageCards ?? []) await card(box, snap);
}

const BUILTIN_THEMES = ['studio', 'midnight', 'dusk', 'oled', 'phosphor', 'paper'];
const STUDIO_VARS = { '--bg': '#121314', '--surface': '#1A1B1D', '--accent': '#7FBF62', '--text': '#ECEDEF', '--info': '#7FC8F8' };

/** Reads a theme's main colors from its CSS, falling back to the default look. */
function themeVars(css) {
  const v = { ...STUDIO_VARS };
  for (const m of css.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)) v[m[1]] = m[2].trim();
  return v;
}

function themeLabel(name) {
  if (name.startsWith('ext:')) return name.slice(4);
  if (name === 'oled') return t('settings.oled');
  return name.charAt(0).toUpperCase() + name.slice(1);
}

async function appearanceSection(box, snap) {
  const themes = await api.call('list_themes');
  const current = snap.settings.appearance.theme;
  const cssOf = Object.fromEntries(await Promise.all(themes.map(async (th) => [th, th === 'studio' ? '' : await api.call('theme_css', { name: th })])));
  const builtIn = BUILTIN_THEMES.includes(current);
  // Built-in themes aren't edited in place: changes start a "custom" copy.
  const editing = builtIn ? 'custom' : current;
  const starter = t('settings.overrides_for_dittos_look_every');
  const css = builtIn ? (cssOf[current] || starter) : (cssOf[current] ?? (await api.call('theme_css', { name: editing }))) || starter;
  const area = h('textarea.input', { rows: 12, spellcheck: false, 'aria-label': t('settings.custom_css'), value: css, style: { width: '100%' } });
  const preview = debounce(() => {
    let el = document.getElementById('theme-css');
    if (el) el.textContent = area.value;
  }, 150);
  area.addEventListener('input', preview);
  const card = (th) => {
    const v = themeVars(cssOf[th] ?? '');
    return h('button.theme-card', { type: 'button', 'aria-pressed': String(th === current), title: BUILTIN_THEMES.includes(th) ? t('settings.built_in') : th.startsWith('ext:') ? t('settings.from_extension') : `themes/${th}/theme.css`, onClick: async () => { await api.call('set_theme', { name: th }); await applyTheme(th); await ditto.refresh(); rerender(); } },
      h('span.swatch', { style: { background: `linear-gradient(90deg, ${v['--bg']} 0 46%, ${v['--surface']} 46% 62%, ${v['--accent']} 62% 80%, ${v['--text']} 80%)` } }),
      themeLabel(th));
  };
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.appearance')),
    h('div.theme-grid', themes.map(card)),
    builtIn ? h('p.muted', { style: { margin: 0, fontSize: '12px' } }, t('settings.builtin_theme_note', { theme: themeLabel(current) })) : null,
    h('label.col', { style: { gap: '6px' } },
      h('span.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, h('span.muted', t('settings.custom_css_themes_editing_theme', { editing })), h('span', { style: { color: 'var(--accent)' } }, t('settings.live_preview'))),
      area),
    h('div.row',
      h('button.btn.primary', { type: 'button', onClick: async () => {
        try {
          await api.call('save_theme_css', { name: editing, css: area.value });
        } catch (e) {
          return ditto.toast(String(e));
        }
        await api.call('set_theme', { name: editing });
        ditto.toast(t('settings.theme_editing_saved', { editing }));
        await ditto.refresh();
        rerender();
      } }, t('settings.save_theme')),
      h('button.btn', { type: 'button', onClick: () => api.call('open_folder', { path: 'themes' }) }, t('settings.open_themes_folder')),
      h('span.muted', { style: { fontSize: '12px' } }, t('settings.heavy_effects_like_big_blurs')))));
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.player')),
    h('label.row', { style: { justifyContent: 'space-between', gap: '16px' } },
      h('span.col', { style: { gap: '2px' } }, h('span', t('settings.player_position')), h('span.muted', { style: { fontSize: '12px' } }, t('settings.player_position_note'))),
      segmented([['strip', t('settings.player_strip')], ['page', t('settings.player_page')], ['sidebar', t('settings.player_sidebar')]], ({ page: 'page', window: 'page', sidebar: 'sidebar' })[snap.settings.appearance.player_position] ?? 'strip', async (v) => { await api.call('set_player_position', { value: v }); await ditto.refresh(); }, t('settings.player_position')))));
}

/** "Low latency · 3.0 ms periods · exclusive mic", "Standard", or why low latency isn't running. */
function backendText(b) {
  if (!b) return '—';
  if (b.low_latency) {
    const parts = [t('settings.backend_low_latency')];
    if (b.period_ms) parts.push(t('settings.backend_period', { ms: b.period_ms.toFixed(1) }));
    if (b.exclusive_mic) parts.push(t('settings.backend_exclusive'));
    return parts.join(' · ');
  }
  return b.fallback ? t('settings.backend_standard_fallback') : t('settings.backend_standard');
}

/** Update checks, the current status and the changelog. */
function updatesCard(snap) {
  const line = h('span.muted', { style: { fontSize: '13px' } });
  const buttons = h('div.row.wrap', { style: { gap: '8px' } });
  const draw = (s) => {
    clear(line).append(statusText(s));
    clear(buttons);
    const st = s?.state;
    if (st === 'available') {
      buttons.append(
        h('button.btn.primary', { type: 'button', onClick: installUpdate }, t('update.update_to', { version: `v${s.version}` })),
        h('button.btn', { type: 'button', onClick: () => showUpdateNotes(s) }, t('update.whats_new')));
    } else {
      buttons.append(h('button.btn', { type: 'button', disabled: ['checking', 'downloading', 'installing'].includes(st), onClick: () => api.call('update_check') }, t('update.check_now')));
    }
    buttons.append(h('button.btn', { type: 'button', onClick: openChangelog }, t('update.changelog')));
  };
  draw(null);
  api.call('update_status').then(draw).catch(() => {});
  ditto.onPage('update:status', draw);
  return h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('update.title')),
    h('label.row', { style: { justifyContent: 'space-between', gap: '16px' } },
      h('span.col', { style: { gap: '2px' } }, h('span', t('update.auto_check')), h('span.muted', { style: { fontSize: '12px' } }, t('update.auto_check_note'))),
      switchEl(snap.settings.check_updates !== false, async (on) => { await api.call('set_check_updates', { on }); ditto.refresh(); }, t('update.auto_check'))),
    line,
    buttons);
}

async function appSection(box, snap) {
  const about = (await api.call('about').catch(() => null)) ?? {};
  const stat = (label, key, note) => h('div.row', { style: { justifyContent: 'space-between' } },
    h('span.col', { style: { gap: 0 } }, h('span', label), note ? h('span.muted', { style: { fontSize: '12px' } }, note) : null),
    h('b.mono.readout', { 'data-stat': key }, '—'));
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.about')),
    h('div.row', { style: { justifyContent: 'space-between' } }, h('span', t('settings.version')), h('span.mono', about.version ? `v${about.version}` : '—')),
    about.data_dir ? h('div.row', { style: { justifyContent: 'space-between', gap: '16px' } }, h('span', t('settings.data_folder')), h('button.link.mono', { type: 'button', style: { fontSize: '12px', textAlign: 'right', overflowWrap: 'anywhere' }, onClick: () => api.call('open_folder', {}) }, about.data_dir)) : null,
    stat(t('settings.latency'), 'latency', t('settings.from_your_mic_to_virtual')),
    h('div.row', { style: { justifyContent: 'space-between', gap: '16px' } }, h('span', t('settings.audio_backend')), h('b.mono', { style: { textAlign: 'right' } }, backendText(about.backend))),
    stat(t('settings.sample_rate'), 'rate'),
    stat(t('settings.dropouts'), 'dropouts', t('settings.moments_audio_couldnt_keep_up')),
    stat(t('settings.cpu_use'), 'cpu', t('settings.cpu_use_note'))));
  box.append(updatesCard(snap));
  box.append(h('div.card.col', { style: { gap: '14px' } },
    h('h2', t('settings.app_startup')),
    h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('settings.start_minimized_to_tray')), switchEl(snap.settings.start_minimized, async (on) => { await api.call('set_start_minimized', { on }); ditto.refresh(); }, t('settings.start_minimized'))),
    h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('settings.closing_window_keeps_ditto_running')),
    h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('settings.privacy_all_audio_recordings_and'))));
  box.append(h('div.card.col', { style: { gap: '12px' }, 'data-part': 'tour-card' },
    h('h2', t('settings.tour')),
    h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('settings.tour_about')),
    h('div.row.wrap', { style: { gap: '8px' } },
      h('button.btn.primary', { type: 'button', onClick: () => ditto.startTour('basic') }, t('settings.tour_basic')),
      h('button.btn', { type: 'button', onClick: () => ditto.startTour('full') }, t('settings.tour_full')))));
}

ditto.registerPage({
  id: 'settings',
  title: t('settings.title'),
  icon: icons.gear,
  section: 'bottom',
  order: 1000,
  showStatus: false,
  async render(body) {
    const snap = ditto.state;
    const content = h('div.col', { style: { flex: '999 1 560px', minWidth: 0, gap: '16px' } });
    // Modules and extensions add their own sections with ditto.registerSettings().
    const extra = ditto.settingsSections.map((s) => [s.id, s.title]);
    const all = [...SECTIONS.slice(0, 2), ...extra, ...SECTIONS.slice(2)];
    body.append(h('div.settings-layout',
      h('nav.settings-nav', { 'aria-label': t('settings.settings_sections') }, all.map(([id, name]) => h('button.nav-item', { type: 'button', 'aria-current': ui.section === id ? 'page' : null, onClick: () => { ui.section = id; rerender(); } }, name))),
      content));
    const builtin = { audio: audioSection, hotkeys: hotkeySection, storage: storageSection, appearance: appearanceSection, app: appSection }[ui.section];
    if (builtin) await builtin(content, snap);
    else await ditto.settingsSections.find((s) => s.id === ui.section)?.render(content, snap);
    if (ui.goTo) content.querySelector(`[data-action="${CSS.escape(ui.goTo)}"]`)?.scrollIntoView({ block: 'center' });
    ui.goTo = null;
  },
});
