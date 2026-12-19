// The extension guide: Markdown pages from docs/extensions/, built into the
// app, plus an effect reference generated from the installed effects.
import { t } from './i18n.js';
import { h } from './dom.js';
import { ditto } from './app.js';

export const GUIDE_PAGES = () => [
  ['index', t('extensions.guide_overview')],
  ['builder', t('extensions.guide_builder')],
  ['themes', t('extensions.guide_themes')],
  ['code-effects', t('extensions.guide_code_effects')],
  ['modules', t('extensions.guide_modules')],
  ['sharing', t('extensions.guide_sharing')],
  ['effects', t('extensions.guide_effect_reference')],
];

const cache = new Map();

async function load(page) {
  if (!cache.has(page)) {
    const res = await fetch(`./docs/extensions/${page}.md`);
    if (!res.ok) throw new Error(`${page}.md: ${res.status}`);
    cache.set(page, await res.text());
  }
  return cache.get(page);
}

export const slug = (s) => s.toLowerCase().replace(/<[^>]+>/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');

const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

/** Inline Markdown: code, bold, italic, links. Input is plain text. */
function inline(text) {
  const codes = [];
  let s = esc(text).replace(/`([^`]+)`/g, (_, c) => `\u0000${codes.push(c) - 1}\u0000`);
  s = s
    .replace(/\*\*([^*]+)\*\*/g, '<b>$1</b>')
    .replace(/(^|[^*\w])\*([^*\s][^*]*)\*(?!\w)/g, '$1<i>$2</i>')
    .replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, href) => `<a href="${href}" data-guide-link="${href}">${label}</a>`);
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[i]}</code>`);
}

function html(tag, markup, props = {}) {
  const el = h(tag, props);
  el.innerHTML = markup;
  return el;
}

const cells = (line) => line.trim().replace(/^\||\|$/g, '').split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, '|'));

/** Block Markdown to DOM nodes: headings, paragraphs, lists, tables, code, rules. */
export function renderMarkdown(src) {
  const out = [];
  const lines = src.replace(/\r/g, '').split('\n');
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (/^```/.test(line)) {
      const body = [];
      for (i++; i < lines.length && !/^```/.test(lines[i]); i++) body.push(lines[i]);
      i++;
      out.push(h('pre.guide-code', h('code', body.join('\n'))));
      continue;
    }
    const hd = /^(#{1,4})\s+(.*)$/.exec(line);
    if (hd) {
      out.push(html(`h${hd[1].length}`, inline(hd[2]), { id: slug(hd[2]) }));
      i++;
      continue;
    }
    if (/^\|/.test(line)) {
      const rows = [];
      for (; i < lines.length && /^\|/.test(lines[i]); i++) rows.push(lines[i]);
      const [head, , ...rest] = rows;
      out.push(h('div.guide-table', h('table',
        h('thead', h('tr', cells(head).map((c) => html('th', inline(c))))),
        h('tbody', rest.map((r) => h('tr', cells(r).map((c) => html('td', inline(c)))))))));
      continue;
    }
    if (/^\s*([-*]|\d+\.)\s+/.test(line)) {
      const ordered = /^\s*\d+\./.test(line);
      const items = [];
      for (; i < lines.length; i++) {
        const m = /^(\s*)([-*]|\d+\.)\s+(.*)$/.exec(lines[i]);
        if (m) items.push({ depth: m[1].length >= 2 ? 1 : 0, text: m[3] });
        else if (/^\s{2,}\S/.test(lines[i]) && items.length) items[items.length - 1].text += ` ${lines[i].trim()}`;
        else break;
      }
      const list = h(ordered ? 'ol' : 'ul');
      let sub = null;
      for (const it of items) {
        if (it.depth && list.lastChild) {
          if (!sub || sub.parentNode !== list.lastChild) {
            sub = h('ul');
            list.lastChild.append(sub);
          }
          sub.append(html('li', inline(it.text)));
        } else {
          list.append(html('li', inline(it.text)));
        }
      }
      out.push(list);
      continue;
    }
    if (/^---+\s*$/.test(line)) {
      out.push(h('hr'));
      i++;
      continue;
    }
    if (!line.trim()) {
      i++;
      continue;
    }
    const para = [];
    for (; i < lines.length && lines[i].trim() && !/^(#{1,4}\s|```|\||\s*([-*]|\d+\.)\s)/.test(lines[i]); i++) para.push(lines[i].trim());
    out.push(html('p', inline(para.join(' '))));
  }
  return out;
}

// ---------------------------------------------------------------- effect reference

function fmt(n) {
  return Number.isInteger(n) ? String(n) : String(Math.round(n * 1000) / 1000);
}

function paramRange(p) {
  const type = p.type ?? p.kind?.type ?? 'float';
  const options = p.options ?? p.kind?.options;
  if (type === 'bool') return t('extensions.guide_on_off');
  if (type === 'enum' || type === 'choice') return (options ?? []).map((o, n) => `${n} = ${o}`).join(', ');
  return `${fmt(p.min)} … ${fmt(p.max)}${p.unit ? ` ${p.unit}` : ''}`;
}

function effectReference() {
  const effects = [...(ditto.state?.effects ?? [])].sort((a, b) => (a.category || '').localeCompare(b.category || '') || a.name.localeCompare(b.name));
  const nodes = [h('h1', { id: 'effects' }, t('extensions.guide_effect_reference')), h('p', t('extensions.guide_effect_reference_intro'))];
  let cat = null;
  for (const fx of effects) {
    if (fx.category !== cat) {
      cat = fx.category;
      nodes.push(h('h2', { id: slug(cat || 'other') }, cat || t('extensions.guide_other')));
    }
    nodes.push(h('h3', { id: slug(fx.id) }, fx.name, ' ', h('code', fx.id)));
    if (fx.description) nodes.push(h('p.muted', fx.description));
    nodes.push(fx.params.length
      ? h('div.guide-table', h('table',
        h('thead', h('tr', [t('extensions.guide_setting_id'), t('extensions.guide_setting_name'), t('extensions.guide_setting_range'), t('extensions.guide_setting_default')].map((c) => h('th', c)))),
        h('tbody', fx.params.map((p) => h('tr', h('td', h('code', p.id)), h('td', p.name), h('td', paramRange(p)), h('td', fmt(p.default)))))))
      : h('p.muted', t('extensions.guide_no_settings')));
  }
  return nodes;
}

// ---------------------------------------------------------------- view

/**
 * Renders the guide into `body`. `state` is { page, anchor } and is updated as
 * the reader follows links; `onNavigate()` lets the caller remember it.
 */
export async function renderGuide(body, state, { onClose, onNavigate } = {}) {
  const article = h('article.guide-article');
  const nav = h('nav.guide-nav', { 'aria-label': t('extensions.guide') });

  async function show(page, anchor) {
    state.page = page;
    state.anchor = anchor ?? null;
    onNavigate?.(state);
    for (const a of nav.querySelectorAll('button')) a.setAttribute('aria-current', a.dataset.page === page ? 'page' : 'false');
    let nodes;
    try {
      nodes = page === 'effects' ? effectReference() : renderMarkdown(await load(page));
    } catch (e) {
      nodes = [h('div.notice.warn', String(e?.message ?? e))];
    }
    article.replaceChildren(...nodes);
    const target = anchor ? article.querySelector(`#${CSS.escape(anchor)}`) : null;
    if (target) target.scrollIntoView({ block: 'start' });
    else article.scrollTop = 0;
  }

  article.addEventListener('click', (e) => {
    const a = e.target.closest('a[data-guide-link]');
    if (!a) return;
    e.preventDefault();
    const href = a.dataset.guideLink;
    if (/^https?:/i.test(href)) {
      ditto.api.call('open_url', { url: href }).catch((err) => ditto.toast(String(err?.message ?? err)));
      return;
    }
    const [file, anchor] = href.split('#');
    if (!file) {
      article.querySelector(`#${CSS.escape(anchor)}`)?.scrollIntoView({ block: 'start' });
      return;
    }
    show(file.replace(/\.md$/, ''), anchor);
  });

  nav.append(...GUIDE_PAGES().map(([page, label]) => h('button.guide-nav-item', { type: 'button', 'data-page': page, onClick: () => show(page) }, label)));

  body.append(h('div.guide', { 'data-part': 'extension-guide' },
    h('div.guide-side',
      onClose ? h('button.btn.sm', { type: 'button', onClick: onClose }, `← ${t('extensions.guide_back')}`) : null,
      nav),
    article));
  await show(state.page || 'index', state.anchor);
}
