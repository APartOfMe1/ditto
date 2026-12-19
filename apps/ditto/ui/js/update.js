// Updates and the changelog: the card that offers a new version, the
// "What's new" window after an update, and the changelog dialog that
// Settings opens. The text comes from CHANGELOG.md (see changelog.rs).

import { h, svg, icons } from './dom.js';
import { t } from './i18n.js';
import { ditto } from './app.js';

const api = ditto.api;
let status = null;
let dismissed = false;
let asked = false; // the user clicked Update, so a failure is worth showing
let card = null;

/** A changelog bullet: **bold**, `code` and [links](https://…); the rest is plain text. */
export function inline(text) {
  const out = [];
  const re = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\((https:\/\/[^)\s]+)\)/g;
  let last = 0;
  for (const m of text.matchAll(re)) {
    if (m.index > last) out.push(text.slice(last, m.index));
    if (m[1] != null) out.push(h('b', m[1]));
    else if (m[2] != null) out.push(h('code', m[2]));
    else out.push(h('button.link', { type: 'button', onClick: () => api.call('open_url', { url: m[4] }) }, m[3]));
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function releaseList(releases) {
  return h('div.notes', releases.map((r) => h('section',
    h('h3', `v${r.version}`, r.date ? h('span.muted', `  ${r.date}`) : null),
    r.groups.map((g) => [g.title ? h('h4', g.title) : null, h('ul', g.items.map((i) => h('li', inline(i))))]))));
}

/** A dialog listing releases. `actions` ({ label, run, primary }) go before Close. */
export function notesDialog(title, releases, actions = []) {
  const dlg = h('dialog.notes-dialog',
    h('h2', title),
    releases.length ? releaseList(releases) : h('p.muted', t('update.no_notes')),
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '16px' } },
      actions.map((a) => h(a.primary ? 'button.btn.primary' : 'button.btn', { type: 'button', onClick: () => { dlg.close(); a.run(); } }, a.label)),
      h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.close'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

/** Every version's notes (Settings > App & startup). */
export async function openChangelog() {
  notesDialog(t('update.changelog_title'), await api.call('changelog').catch(() => []));
}

/** Downloads the new version, installs it and restarts Ditto. */
export function installUpdate() {
  asked = true;
  dismissed = false;
  api.call('update_install');
}

/** The new version's notes, with an Update button. */
export function showUpdateNotes(s) {
  notesDialog(t('update.whats_new_in', { version: `v${s.version}` }), s.notes ?? [], [{ label: t('update.update_and_restart'), primary: true, run: installUpdate }]);
}

/** One line on where updating stands, for the card and Settings. */
export function statusText(s) {
  switch (s?.state) {
    case 'checking': return t('update.checking');
    case 'up_to_date': return t('update.up_to_date');
    case 'available': return t('update.available', { version: `v${s.version}` });
    case 'downloading': return t('update.downloading', { version: `v${s.version}`, pct: s.total ? Math.round((s.done / s.total) * 100) : 0 });
    case 'installing': return t('update.restarting');
    case 'failed': return t('update.failed', { error: s.error ?? '' });
    default: return t('update.not_checked');
  }
}

function drawCard() {
  const s = status;
  const busy = s && (s.state === 'downloading' || s.state === 'installing');
  const show = s && !dismissed && ((s.state === 'available' && !s.skipped) || busy || (s.state === 'failed' && asked));
  if (!show) {
    card?.remove();
    card = null;
    return;
  }
  const close = h('button.btn.sm.ghost.icon-btn', { type: 'button', 'aria-label': t('update.dismiss'), onClick: () => { dismissed = true; drawCard(); } }, svg(icons.x, 14));
  let buttons = [];
  if (s.state === 'available') {
    buttons = [
      h('button.btn.sm.primary', { type: 'button', onClick: installUpdate }, t('update.update')),
      h('button.btn.sm', { type: 'button', onClick: () => showUpdateNotes(s) }, t('update.whats_new')),
      h('button.btn.sm.ghost', { type: 'button', onClick: () => api.call('update_skip', { version: s.version }) }, t('update.skip')),
    ];
  } else if (s.state === 'failed' && s.page) {
    buttons = [h('button.btn.sm', { type: 'button', onClick: () => api.call('open_url', { url: s.page }) }, t('update.open_page'))];
  }
  const el = h('div.toast.update-card', { role: 'status' },
    h('div.row', { style: { justifyContent: 'space-between', alignSelf: 'stretch', gap: '12px' } },
      h('span', s.state === 'available' ? t('update.available_title', { version: `v${s.version}` }) : statusText(s)),
      busy ? null : close),
    buttons.length ? h('div.row.wrap', { style: { gap: '8px' } }, buttons) : null);
  if (card) card.replaceWith(el);
  else document.getElementById('toasts').append(el);
  card = el;
}

/** Called once the app has started. */
export async function startUpdates() {
  api.on('update:status', (s) => {
    status = s;
    drawCard();
  });
  status = await api.call('update_status').catch(() => null);
  drawCard();
  const notes = await api.call('whats_new').catch(() => []);
  if (notes?.length) notesDialog(t('update.whats_new_in', { version: `v${notes[0].version}` }), notes);
}
