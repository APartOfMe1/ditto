// Reusable controls. paramControl() builds the right widget from a
// parameter spec, which is how effects get their UI for free.

import { t } from './i18n.js';
import { h, fmtValue } from './dom.js';
import * as api from './api.js';

const isLog = (s) => s.type === 'float' && s.min > 0 && s.max / s.min >= 50;

/** Maps a value to 0..1 along the control (log for wide Hz ranges). */
export function toUnit(s, v) {
  if (s.max === s.min) return 0;
  if (isLog(s)) return Math.log(v / s.min) / Math.log(s.max / s.min);
  return (v - s.min) / (s.max - s.min);
}

export function fromUnit(s, u) {
  u = Math.min(1, Math.max(0, u));
  if (isLog(s)) return s.min * Math.pow(s.max / s.min, u);
  return s.min + u * (s.max - s.min);
}

export function knob(unit, size = 32) {
  const C = 2 * Math.PI * 14;
  const el = h('span', {
    html: `<svg width="${size}" height="${size}" viewBox="0 0 36 36" aria-hidden="true"><circle cx="18" cy="18" r="14" fill="none" stroke="var(--track)" stroke-width="4"/><circle cx="18" cy="18" r="14" fill="none" stroke="var(--accent)" stroke-width="4" stroke-dasharray="${(unit * C).toFixed(1)} 200" transform="rotate(-90 18 18)"/></svg>`,
    style: { display: 'inline-flex' },
  });
  return el;
}

export function switchEl(checked, onChange, label) {
  return h('label.switch', h('input', { type: 'checkbox', checked, 'aria-label': label, onChange: (e) => onChange(e.target.checked) }), h('span'));
}

export function segmented(options, value, onChange, label) {
  const group = h(
    'div.seg',
    { role: 'group', 'aria-label': label },
    options.map(([v, text]) => h('button', { type: 'button', 'aria-pressed': String(v === value), onClick: (e) => {
      for (const b of group.children) b.setAttribute('aria-pressed', String(b === e.currentTarget));
      onChange(v);
    } }, text)),
  );
  return group;
}

/** A labelled control for one parameter. onInput(value) fires while dragging. */
export function paramControl(spec, value, onInput) {
  const readout = h('span.mono', fmtValue(spec, value));
  const top = h('div.param-top', h('span', spec.name), readout);
  if (spec.type === 'bool') {
    return h('div.param', h('div.param-top', h('span', spec.name), switchEl(value >= 0.5, (on) => onInput(on ? 1 : 0), spec.name)));
  }
  if (spec.type === 'enum') {
    return h('div.param', top, segmented(spec.options.map((o, i) => [i, o]), Math.round(value), (i) => {
      readout.textContent = fmtValue(spec, i);
      onInput(i);
    }, spec.name));
  }
  const steps = spec.type === 'int' ? spec.max - spec.min : 1000;
  const range = h('input', {
    type: 'range',
    min: 0,
    max: steps,
    step: 1,
    value: Math.round(toUnit(spec, value) * steps),
    'aria-label': spec.name,
  });
  const paint = () => range.style.setProperty('--fill', `${(range.value / steps) * 100}%`);
  paint();
  range.addEventListener('input', () => {
    let v = fromUnit(spec, range.value / steps);
    if (spec.type === 'int') v = Math.round(v);
    readout.textContent = fmtValue(spec, v);
    paint();
    onInput(v);
  });
  range.addEventListener('dblclick', () => {
    range.value = Math.round(toUnit(spec, spec.default) * steps);
    readout.textContent = fmtValue(spec, spec.default);
    paint();
    onInput(spec.default);
  });
  return h('div.param', { title: t('common.double_click_to_reset') }, top, range);
}

/** Horizontal LED meter; call .set(peak) to update. */
export function ledMeter(n = 14) {
  const leds = Array.from({ length: n }, () => h('i'));
  const el = h('div.ledbar', { 'aria-hidden': 'true' }, leds);
  el.set = (peak) => {
    const db = peak > 1e-6 ? 20 * Math.log10(peak) : -120;
    const lit = Math.round(((db + 60) / 60) * n);
    if (lit === el.lit) return; // nothing changed: skip the style work
    el.lit = lit;
    leds.forEach((l, i) => {
      l.className = i < lit ? (i >= n - 2 ? 'hot' : 'on') : '';
    });
  };
  return el;
}

/**
 * A small right-click menu at the pointer. items: [{ label, onClick, danger }]
 * or null for a divider. Closes on Escape, scroll or a click elsewhere.
 */
export function contextMenu(e, items) {
  // `e` can also be a plain { clientX, clientY }, for menus that load something first.
  e.preventDefault?.();
  e.stopPropagation?.();
  // Opened by a click on a button (not a right-click): drop down under it.
  if (e.type === 'click' && e.currentTarget?.getBoundingClientRect) {
    const r = e.currentTarget.getBoundingClientRect();
    e = { clientX: r.left, clientY: r.bottom + 4 };
  }
  document.querySelector('.ctx-menu')?.remove();
  const menu = h('div.ctx-menu', { role: 'menu' },
    items.filter((x) => x !== undefined).map((it) => it === null
      ? h('hr')
      : it.header
        ? h('span.ctx-head', it.header)
        : it.swatches
          // A row of colour dots: { swatches: [{ value, label, checked }], onPick(value) }.
          ? h('div.ctx-swatches', it.swatches.map((sw) => h('button.ctx-swatch', { type: 'button', role: 'menuitemradio', 'aria-checked': String(!!sw.checked), 'aria-label': sw.label, title: sw.label, 'data-color': sw.value ?? 'none', onClick: () => { close(); it.onPick(sw.value); } })))
          : h('button', { type: 'button', role: it.checked != null ? 'menuitemradio' : 'menuitem', 'aria-checked': it.checked != null ? String(!!it.checked) : null, class: it.danger ? 'danger' : '', onClick: () => { close(); it.onClick(); } }, it.checked ? h('span.ctx-check', '✓') : it.checked === false ? h('span.ctx-check') : null, it.label)));
  const close = () => {
    menu.remove();
    window.removeEventListener('pointerdown', outside, true);
    window.removeEventListener('keydown', esc, true);
    window.removeEventListener('blur', close);
    document.removeEventListener('scroll', scrolled, true);
  };
  const scrolled = (ev) => { if (!menu.contains(ev.target)) close(); };
  const outside = (ev) => { if (!menu.contains(ev.target)) close(); };
  const esc = (ev) => { if (ev.key === 'Escape') close(); };
  document.body.append(menu);
  const r = menu.getBoundingClientRect();
  menu.style.left = `${Math.min(e.clientX, innerWidth - r.width - 8)}px`;
  menu.style.top = `${Math.min(e.clientY, innerHeight - r.height - 8)}px`;
  window.addEventListener('pointerdown', outside, true);
  window.addEventListener('keydown', esc, true);
  window.addEventListener('blur', close);
  document.addEventListener('scroll', scrolled, true);
  menu.querySelector('button')?.focus();
}

export function toDb(peak) {
  return peak > 1e-6 ? 20 * Math.log10(peak) : -120;
}

/** Simple modal prompt; resolves to the text or null. */
export function prompt(title, value = '', placeholder = '') {
  return new Promise((resolve) => {
    const input = h('input.input', { value, placeholder, style: { width: '100%' } });
    const dlg = h(
      'dialog',
      h('h2', title),
      h('form', { method: 'dialog', class: 'col' }, input, h('div.row', { style: { justifyContent: 'flex-end' } },
        h('button.btn', { type: 'button', onClick: () => dlg.close('') }, t('common.cancel')),
        h('button.btn.primary', { value: 'ok' }, t('common.ok')))),
    );
    dlg.addEventListener('close', () => {
      resolve(dlg.returnValue === 'ok' ? input.value.trim() : null);
      dlg.remove();
    });
    document.body.append(dlg);
    dlg.showModal();
    input.select();
  });
}

export function confirmBox(title, body, okText = t('common.delete')) {
  return new Promise((resolve) => {
    const dlg = h(
      'dialog',
      h('h2', title),
      h('p.muted', body),
      h('form', { method: 'dialog', class: 'row', style: { justifyContent: 'flex-end' } },
        h('button.btn', { value: '' }, t('common.cancel')),
        h('button.btn.danger', { value: 'ok' }, okText)),
    );
    dlg.addEventListener('close', () => {
      resolve(dlg.returnValue === 'ok');
      dlg.remove();
    });
    document.body.append(dlg);
    dlg.showModal();
  });
}

// ---------------------------------------------------------------- hotkey capture

const CODE_NAMES = {
  Space: 'Space', Enter: 'Enter', NumpadEnter: 'Enter', Tab: 'Tab', Backspace: 'Backspace', Escape: 'Esc', Pause: 'Pause',
  CapsLock: 'CapsLock', ScrollLock: 'ScrollLock', PageUp: 'PageUp', PageDown: 'PageDown', Home: 'Home', End: 'End',
  Insert: 'Insert', Delete: 'Delete', ArrowLeft: 'Left', ArrowUp: 'Up', ArrowRight: 'Right', ArrowDown: 'Down',
  NumpadMultiply: 'Num*', NumpadAdd: 'Num+', NumpadSubtract: 'Num-', NumpadDecimal: 'Num.', NumpadDivide: 'Num/',
  Semicolon: ';', Equal: '=', Comma: ',', Minus: '-', Period: '.', Slash: '/', Backquote: '`',
  BracketLeft: '[', Backslash: '\\', BracketRight: ']', Quote: "'",
};
const MODIFIERS = ['Control', 'Shift', 'Alt', 'Meta', 'OS'];

/** Ditto's name for the (non-modifier) key in a key event, or null. */
function keyName(e) {
  let key = CODE_NAMES[e.code];
  if (!key && /^Key[A-Z]$/.test(e.code)) key = e.code.slice(3);
  if (!key && /^Digit\d$/.test(e.code)) key = e.code.slice(5);
  if (!key && /^Numpad\d$/.test(e.code)) key = `Num${e.code.slice(6)}`;
  if (!key && /^F\d{1,2}$/.test(e.code)) key = e.code;
  return key ?? null;
}

const modsOf = (e) => [e.ctrlKey && 'Ctrl', e.shiftKey && 'Shift', e.altKey && 'Alt', e.metaKey && 'Win'].filter(Boolean);

/** The chord name Ditto uses ("Ctrl+Shift+F9") for a key event, or null. */
export function chordFromEvent(e) {
  const key = keyName(e);
  if (!key) return null;
  const mods = modsOf(e);
  return key === 'Esc' && !mods.length ? 'Esc' : [...mods, key].join('+');
}

/** Most non-modifier keys in one hotkey (matches the engine). */
const MAX_KEYS = 3;

let capturing = null;

/**
 * Waits for the next key (or middle / side mouse button) and resolves with
 * its chord, or null if cancelled with Esc or by clicking elsewhere. Keys
 * come from the window while Ditto has focus and from the global hook
 * otherwise, whichever is first.
 */
export function captureHotkey() {
  capturing?.(null);
  document.activeElement?.blur?.();
  return new Promise((resolve) => {
    const live = h('b', t('common.press_keys'));
    const pill = h('div.capture-pill', { role: 'status' }, live, h('span.muted', t('common.capture_hint', { count: MAX_KEYS })));
    document.body.append(pill);
    let done = false;
    const finish = (chord) => {
      if (done) return;
      done = true;
      capturing = null;
      pill.remove();
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('mousedown', onMouse, true);
      off();
      api.call('cancel_capture').catch(() => {});
      resolve(chord && chord !== 'Esc' ? chord : null);
    };
    const swallow = (e) => { e.preventDefault(); e.stopPropagation(); };
    // Keys held now, and the biggest chord seen; it's saved when every key
    // is let go, so combos like Ctrl+A+S work.
    const held = [];
    let best = null;
    const onKey = (e) => {
      swallow(e);
      if (MODIFIERS.includes(e.key) || e.repeat) return;
      const key = keyName(e);
      if (!key) return;
      if (key === 'Esc' && !modsOf(e).length && !held.length) return finish(null);
      if (!held.includes(key) && held.length < MAX_KEYS) held.push(key);
      if (!best || held.length >= best.keys.length) best = { mods: modsOf(e), keys: [...held] };
      live.textContent = [...best.mods, ...best.keys].join('+');
    };
    const onKeyUp = (e) => {
      swallow(e);
      const key = keyName(e);
      const i = key ? held.indexOf(key) : -1;
      if (i >= 0) held.splice(i, 1);
      if (!held.length && best) finish([...best.mods, ...best.keys].join('+'));
    };
    const onMouse = (e) => {
      const name = { 1: 'MouseMiddle', 3: 'Mouse4', 4: 'Mouse5' }[e.button];
      swallow(e);
      if (!name) return finish(null); // a left / right click elsewhere cancels
      const mods = [e.ctrlKey && 'Ctrl', e.shiftKey && 'Shift', e.altKey && 'Alt'].filter(Boolean);
      finish([...mods, name].join('+'));
    };
    const off = api.on('hotkey:captured', ({ chord }) => finish(chord));
    capturing = finish;
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('keyup', onKeyUp, true);
    // Let the click that started capture finish first.
    setTimeout(() => !done && window.addEventListener('mousedown', onMouse, true), 0);
    api.call('capture_hotkey').catch(() => {});
  });
}

/**
 * A "key: [F9] Change Clear" row that binds `action`. `onChange` runs after
 * the binding changes (refresh / redraw there).
 */
export function hotkeyPicker(action, chord, onChange, { emptyText = t('common.no_key') } = {}) {
  const set = async (value) => {
    await api.call('bind', { action, chord: value });
    await onChange?.(value);
  };
  return h('span.hotkey-picker',
    chord ? h('span.keycap', chord) : h('span.muted', emptyText),
    h('button.btn.sm', { type: 'button', onClick: async (e) => {
      const btn = e.currentTarget;
      btn.textContent = t('common.press_keys');
      const got = await captureHotkey();
      if (got) await set(got);
      else btn.textContent = chord ? t('common.change') : t('common.set');
    } }, chord ? t('common.change') : t('common.set')),
    chord ? h('button.btn.sm', { type: 'button', onClick: () => set(null) }, t('common.clear')) : null);
}

// ---------------------------------------------------------------- drag and drop
// Pointer-based, because the window's own file drop-in swallows HTML drag
// events inside the page.

/** Makes `el` draggable. `getItem()` returns { label, ... } handed to the drop target. */
export function dragSource(el, getItem) {
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    const sx = e.clientX;
    const sy = e.clientY;
    let ghost = null;
    let item = null;
    let over = null;
    const move = (ev) => {
      if (!ghost) {
        if (Math.hypot(ev.clientX - sx, ev.clientY - sy) < 6) return;
        item = getItem();
        ghost = h('div.drag-ghost', item.label);
        document.body.append(ghost);
        document.body.classList.add('dragging');
      }
      ghost.style.transform = `translate(${ev.clientX + 14}px, ${ev.clientY + 10}px)`;
      const target = document.elementFromPoint(ev.clientX, ev.clientY)?.closest('[data-drop]') ?? null;
      if (target !== over) {
        over?.classList.remove('drop');
        over = target;
        over?.classList.add('drop');
      }
    };
    const up = (ev) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      if (!ghost) return;
      ghost.remove();
      document.body.classList.remove('dragging');
      over?.classList.remove('drop');
      // The click that follows a drag isn't a click.
      const eat = (c) => { c.stopPropagation(); c.preventDefault(); };
      window.addEventListener('click', eat, true);
      setTimeout(() => window.removeEventListener('click', eat, true), 0);
      if (ev.type === 'pointerup' && over) over._drop?.(item);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  });
  return el;
}

/** Lets things from dragSource() be dropped on `el`. */
export function dropTarget(el, onDrop) {
  el.dataset.drop = '';
  el._drop = onDrop;
  return el;
}

// ---------------------------------------------------------------- mixer fader

/**
 * A mixer fader with the live level inside its track: drag, wheel or arrow
 * keys; double-click resets. onInput(value) runs as it moves. Its
 * .mf-level child takes levels through set(peak), like ledMeter().
 */
export function mixFader({ value, min, max, step = 0.5, reset = 0, label, onInput }) {
  const thumb = h('i.mf-thumb');
  const fill = h('i.mf-fill');
  const meter = h('i.mf-level');
  const track = h('i.mf-track', fill, meter);
  const el = h('div.mfader', { role: 'slider', tabindex: 0, 'aria-label': label, 'aria-valuemin': min, 'aria-valuemax': max, 'aria-orientation': 'horizontal', title: t('common.double_click_to_reset') }, track, thumb);
  const unit = (v) => Math.min(1, Math.max(0, (v - min) / (max - min)));
  // Levels above -5 dB turn amber, on the same scale as the fader.
  track.style.setProperty('--hot', `${unit(-5) * 100}%`);
  meter.set = (peak) => {
    const off = Math.round((1 - unit(peak > 1e-6 ? 20 * Math.log10(peak) : -120)) * 200) / 2;
    if (off === meter.off) return; // nothing changed: skip the style work
    meter.off = off;
    meter.style.clipPath = `inset(0 ${off}% 0 0)`;
  };
  const set = (v, fire = true) => {
    v = Math.min(max, Math.max(min, Math.round(v / step) * step));
    value = v;
    thumb.style.left = `${unit(v) * 100}%`;
    fill.style.width = `${unit(v) * 100}%`;
    el.setAttribute('aria-valuenow', String(v));
    if (fire) onInput(v);
  };
  const fromX = (x) => {
    const r = track.getBoundingClientRect();
    return min + ((x - r.left) / r.width) * (max - min);
  };
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    el.setPointerCapture(e.pointerId);
    el.focus();
    // Grab the thumb where it is; click the track to jump.
    const grab = e.target === thumb ? value - fromX(e.clientX) : 0;
    set(fromX(e.clientX) + grab);
    const move = (ev) => set(fromX(ev.clientX) + grab);
    const up = () => { for (const [k, f] of [['pointermove', move], ['pointerup', up], ['pointercancel', up]]) el.removeEventListener(k, f); };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  });
  el.addEventListener('dblclick', () => set(reset));
  el.addEventListener('wheel', (e) => { e.preventDefault(); set(value + (e.deltaY < 0 ? 1 : -1)); }, { passive: false });
  el.addEventListener('keydown', (e) => {
    const d = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1, PageUp: 6, PageDown: -6 }[e.key];
    if (d) { e.preventDefault(); set(value + d); } else if (e.key === 'Home') set(max); else if (e.key === 'End') set(min);
  });
  set(value, false);
  return el;
}
