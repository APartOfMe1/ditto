// The guided tour: opens on first launch, and from Settings › App & startup.
// Each step can switch page, point at a part of the window and add its own
// controls (pick a theme, download the speech model…). The page stays usable
// while the tour is open, so people can try things as they go.

import { h } from './dom.js';
import { t, tx } from './i18n.js';
import { ditto } from './app.js';

const api = ditto.api;
const lib = (cmd, args) => api.module('library', cmd, args);

/** Some of the setup steps do things; these build their extra controls. */
const extras = {
  async cable() {
    const devices = await api.call('list_devices').catch(() => ({ outputs: [] }));
    if (devices.outputs.some((d) => /CABLE Input/i.test(d.name))) return h('div.notice', h('span', tx('tour.cable_found')));
    return h('div.col', { style: { gap: '8px' } },
      h('div.notice.warn', t('tour.cable_missing')),
      h('button.btn.sm', { type: 'button', onClick: () => api.call('open_url', { url: 'https://vb-audio.com/Cable/' }) }, t('tour.get_cable')));
  },
  async quickSearch() {
    return h('button.btn.sm', { type: 'button', onClick: () => api.call('run_action', { action: 'library.search' }) }, t('tour.try_it'));
  },
  async model() {
    const sp = await lib('speech_status').catch(() => null);
    if (!sp) return null;
    if (sp.models.some((m) => m.installed)) return h('div.notice', t('tour.model_installed'));
    const btn = h('button.btn.sm.primary', { type: 'button', onClick: async () => {
      try {
        await lib('download_model', { name: 'base.en' });
        btn.disabled = true;
        btn.textContent = t('tour.model_downloading');
      } catch (e) {
        ditto.toast(String(e));
      }
    } }, t('tour.model_download'));
    if (sp.downloading) {
      btn.disabled = true;
      btn.textContent = t('tour.model_downloading');
    }
    return h('div.col', { style: { gap: '8px', alignItems: 'flex-start' } }, btn, h('span.muted', { style: { fontSize: '12px' } }, t('tour.model_later')));
  },
};

/**
 * The steps, in order. `full: true` steps only show in the full tour.
 * `page` switches page first; `settings` opens a Settings section; `at` is
 * what to point at (the card sits in the middle when it's missing).
 */
const STEPS = [
  { id: 'mic', page: 'voice', at: '[data-part="device-in"]' },
  { id: 'cable', page: 'voice', at: '[data-part="device-out"]', extra: 'cable' },
  { id: 'hear', page: 'voice', at: '[data-part="hear-myself"]' },
  { id: 'clean', page: 'voice', at: '[data-part="clean-voice"]', vars: () => ({ key: ditto.hotkeyFor('voice.bypass') ?? '—' }) },
  { id: 'presets', page: 'voice', at: '[data-part="presets"]' },
  { id: 'chain', page: 'voice', at: '[data-part="fx-tile"]' },
  { id: 'fx_detail', page: 'voice', at: '[data-part="fx-detail"]', full: true },
  { id: 'add_effect', page: 'voice', at: '.fx-tile.add', full: true },
  { id: 'save_preset', page: 'voice', at: '[data-part="preset-actions"]', full: true },
  { id: 'mixer', page: 'voice', at: '[data-part="mixer"]' },
  { id: 'record', page: 'library', at: '.btn.rec', vars: () => ({ key: ditto.hotkeyFor('library.record') ?? '—' }) },
  { id: 'search', page: 'library', at: '.search.big' },
  { id: 'quick_search', page: 'library', at: '[data-part="lib-quick-search"]', extra: 'quickSearch', vars: () => ({ key: ditto.hotkeyFor('library.search') ?? '—' }) },
  { id: 'clips', page: 'library', at: '.clip-table', full: true },
  { id: 'batch', page: 'library', at: '[data-part="lib-batch"]', full: true },
  { id: 'collections', page: 'library', at: '.lib-side', full: true },
  { id: 'pads', page: 'library', at: '.pads-card' },
  { id: 'sentence', page: 'library', at: '.sentence-card', full: true },
  { id: 'timewarp', page: 'timewarp', at: '.tw-slot' },
  { id: 'tw_test', page: 'timewarp', at: '.tw-buttons' },
  { id: 'tw_editor', page: 'timewarp', at: '[data-part="timewarp-editor"]', full: true },
  { id: 'tw_replay', page: 'timewarp', at: '[data-part="timewarp-replay"]', full: true },
  { id: 'vocoder', page: 'vocoder', at: '.voc-songs' },
  { id: 'voc_modes', page: 'vocoder', at: '[data-part="vocoder-mode"]', full: true },
  { id: 'voc_melody', page: 'vocoder', at: '[data-part="vocoder-deck"]', full: true },
  { id: 'voc_controls', page: 'vocoder', at: '[data-part="vocoder-controls"]', full: true },
  { id: 'ext_build', page: 'extensions', at: '[data-part="ext-build"]', full: true },
  { id: 'ext_code', page: 'extensions', at: '[data-part="ext-template"]', full: true },
  { id: 'hotkeys', settings: 'hotkeys', at: '.settings-nav [aria-current="page"]', full: true },
  { id: 'controllers', settings: 'controls', at: '.settings-nav [aria-current="page"]', full: true },
  { id: 'storage', settings: 'storage', at: '.settings-nav [aria-current="page"]', full: true },
  { id: 'theme', settings: 'appearance', at: '.theme-grid' },
  { id: 'model', settings: 'library', extra: 'model' },
  { id: 'done', page: 'voice' },
];

let tour = null;

const ring = () => document.querySelector('.tour-ring');

function end(done = true) {
  if (!tour) return;
  clearInterval(tour.timer);
  window.removeEventListener('keydown', tour.onKey, true);
  tour.card.remove();
  ring()?.remove();
  tour = null;
  if (done) api.call('set_tour_done', { done: true }).catch(() => {});
}

async function go(i) {
  const steps = tour.steps;
  if (i < 0) return;
  if (i >= steps.length) return end();
  tour.i = i;
  const s = steps[i];
  if (s.settings) ditto.openSettings(s.settings);
  else if (s.page && ditto.currentPage !== s.page) ditto.navigate(s.page);
  tour.scrolled = false;
  const vars = s.vars?.() ?? {};
  const last = i === steps.length - 1;
  const extra = s.extra ? h('div.tour-extra') : null;
  tour.card.replaceChildren(...[
    h('div.row', { style: { justifyContent: 'space-between', gap: '12px' } },
      h('span.label', t('tour.step_of', { n: i + 1, total: steps.length })),
      h('button.link', { type: 'button', onClick: () => end() }, t('tour.end'))),
    h('h3', t(`tour.${s.id}_title`, vars)),
    h('p', tx(`tour.${s.id}_body`, vars)),
    extra,
    h('div.row', { style: { justifyContent: 'flex-end', gap: '8px' } },
      i > 0 ? h('button.btn', { type: 'button', onClick: () => go(i - 1) }, t('tour.back')) : null,
      h('button.btn.primary', { type: 'button', onClick: () => go(i + 1) }, last ? t('tour.finish') : t('tour.next'))),
  ].filter(Boolean));
  if (extra) extras[s.extra]().then((el) => el && tour?.i === i && extra.append(el));
  place();
}

/** Keeps the ring on the step's target (pages redraw) and the card beside it. */
function place() {
  if (!tour) return;
  const s = tour.steps[tour.i];
  const target = s.at ? [...document.querySelectorAll(s.at)].find((el) => el.offsetParent !== null) : null;
  const card = tour.card;
  const r = ring();
  const vw = innerWidth;
  const vh = innerHeight;
  const cw = card.offsetWidth;
  const ch = card.offsetHeight;
  if (!target) {
    r.hidden = false;
    r.classList.add('none');
    r.removeAttribute('style');
    card.style.left = `${(vw - cw) / 2}px`;
    card.style.top = `${Math.max(16, (vh - ch) / 2)}px`;
    return;
  }
  if (!tour.scrolled) {
    tour.scrolled = true;
    target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }
  const b = target.getBoundingClientRect();
  const pad = 6;
  r.classList.remove('none');
  Object.assign(r.style, { left: `${b.left - pad}px`, top: `${b.top - pad}px`, width: `${b.width + pad * 2}px`, height: `${b.height + pad * 2}px` });
  // Beside the target if there's room, else below, else above.
  const gap = 16;
  let x;
  let y;
  if (b.right + gap + cw < vw - 12) [x, y] = [b.right + gap, b.top];
  else if (b.left - gap - cw > 12) [x, y] = [b.left - gap - cw, b.top];
  else if (b.bottom + gap + ch < vh - 12) [x, y] = [b.left, b.bottom + gap];
  else [x, y] = [b.left, b.top - gap - ch];
  card.style.left = `${Math.min(Math.max(12, x), vw - cw - 12)}px`;
  card.style.top = `${Math.min(Math.max(12, y), vh - ch - 12)}px`;
}

/** Starts the tour: 'basic' or 'full'. */
function start(kind) {
  end(false);
  const card = h('div.tour-card', { role: 'dialog', 'aria-label': t('tour.aria') });
  const onKey = (e) => {
    if (e.target.closest?.('input, textarea, select')) return;
    if (e.key === 'Escape') { e.preventDefault(); end(); }
    else if (e.key === 'ArrowRight') go(tour.i + 1);
    else if (e.key === 'ArrowLeft') go(tour.i - 1);
  };
  tour = { kind, steps: STEPS.filter((s) => kind === 'full' || !s.full), i: 0, card, onKey, timer: setInterval(place, 150) };
  document.body.append(h('div.tour-ring', { 'aria-hidden': 'true' }), card);
  window.addEventListener('keydown', onKey, true);
  go(0);
}

/** First launch: a welcome that offers either tour. */
function welcome() {
  const dlg = h('dialog.welcome',
    h('h2', t('tour.welcome_title')),
    h('p', t('tour.welcome_body')),
    h('div.col', { style: { gap: '8px' } },
      h('button.choice', { type: 'button', onClick: () => { dlg.close(); start('basic'); } }, h('b', t('tour.basic_name')), h('span.muted', t('tour.basic_about'))),
      h('button.choice', { type: 'button', onClick: () => { dlg.close(); start('full'); } }, h('b', t('tour.full_name')), h('span.muted', t('tour.full_about')))),
    h('div.row', { style: { justifyContent: 'space-between', marginTop: '14px', gap: '12px' } },
      h('span.muted', { style: { fontSize: '12px' } }, t('tour.later_hint')),
      h('button.btn', { type: 'button', onClick: () => { dlg.close(); api.call('set_tour_done', { done: true }).catch(() => {}); } }, t('tour.skip'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

ditto.startTour = start;
ditto.welcome = welcome;
