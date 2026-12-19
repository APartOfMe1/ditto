// All of Ditto's text lives in strings/en.json, grouped by page:
//
//   "library": {
//     "record": "Record",
//     "saved_title": "Saved “{title}”",
//     "count_clips": { "one": "{count} clip", "other": "{count} clips" }
//   }
//
// Code asks for text by key: t('library.record'), t('library.saved_title', { title }).
// {name} is filled from the values passed in (numbers get thousands separators).
// An entry with "one" / "other" forms picks one by the `count` value.
// The Rust side reads the same file (crates/strings), so every message is here.

const LANG = 'en';

const raw = await fetch(new URL('../strings/en.json', import.meta.url))
  .then((r) => r.json())
  .catch((e) => {
    console.error('strings/en.json failed to load', e);
    return {};
  });

const table = new Map();
for (const [group, entries] of Object.entries(raw)) {
  if (group.startsWith('_') || !entries || typeof entries !== 'object') continue;
  for (const [k, v] of Object.entries(entries)) table.set(`${group}.${k}`, v);
}

const plural = new Intl.PluralRules(LANG);
const number = new Intl.NumberFormat(LANG);
const warned = new Set();

/** The text for `key`, with {placeholders} filled from `vars`. */
export function t(key, vars) {
  let text = table.get(key);
  if (text == null) {
    if (!warned.has(key)) {
      warned.add(key);
      console.warn(`No text for "${key}" in strings/en.json`);
    }
    return key;
  }
  if (typeof text === 'object') text = text[plural.select(Number(vars?.count ?? 0))] ?? text.other ?? '';
  if (!vars) return text;
  return text.replace(/\{(\w+)\}/g, (whole, name) => {
    const v = vars[name];
    if (v == null) return whole;
    return typeof v === 'number' ? number.format(v) : String(v);
  });
}

const MARKUP = /<(\/?)(b|i|kbd)>/g;

/**
 * Like t(), but the text may use <b>, <i> and <kbd>. Returns nodes for h():
 * only those three tags are made; everything else stays plain text.
 */
export function tx(key, vars) {
  const text = t(key, vars);
  const frag = document.createDocumentFragment();
  const stack = [frag];
  let last = 0;
  for (const m of text.matchAll(MARKUP)) {
    stack.at(-1).append(text.slice(last, m.index));
    if (m[1]) {
      if (stack.length > 1) stack.pop();
    } else {
      const el = document.createElement(m[2]);
      stack.at(-1).append(el);
      stack.push(el);
    }
    last = m.index + m[0].length;
  }
  stack.at(-1).append(text.slice(last));
  return frag;
}

/** Every key, for the strings check in dev tools. */
export const keys = () => [...table.keys()];
