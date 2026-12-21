// Time-Warp page: hold bindings (speed, pitch mode, reverse…) and "replay that".

import { h, clear, svg, icons } from '../dom.js';
import { switchEl, segmented, confirmBox, hotkeyPicker } from '../controls.js';
import { t } from '../i18n.js';
import { ditto, rerender } from '../app.js';

const api = ditto.api;
const tw = (cmd, args) => api.module('timewarp', cmd, args);
const ui = { selected: null };

const PITCH = [['keep', t('timewarp.keep_pitch')], ['tape', t('timewarp.tape')], ['custom', t('timewarp.custom')]];
const PITCH_HELP = {
  keep: t('timewarp.time_stretched_faster_or_slower'),
  tape: t('timewarp.like_tape_deck_faster_goes'),
  custom: t('timewarp.set_speed_and_pitch_separately'),
};
const TALK = [['mute', t('timewarp.keep_mic_muted')], ['mix', t('timewarp.mix_my_voice_in')], ['stop', t('timewarp.stop_playback')]];

// Speed slider is logarithmic: 0.25x … 4x with 1x in the middle.
const toPos = (s) => (Math.log2(s) + 2) / 4;
const fromPos = (p) => 2 ** (p * 4 - 2);
const fmtSpeed = (s) => `${s < 1 ? s.toFixed(2) : s.toFixed(s % 1 ? 1 : 0)}×`;

function summary(s) {
  const p = { keep: t('timewarp.pitch_kept'), tape: t('timewarp.tape_style'), custom: `${s.semitones > 0 ? '+' : ''}${s.semitones} st` }[s.pitch];
  return [p, s.reverse ? t('timewarp.reversed') : null, s.trim ? t('timewarp.trim_silence') : null, s.with_fx ? t('timewarp.with_preset') : null].filter(Boolean).join(' · ');
}

const rebound = async (chord) => {
  if (chord) ditto.toast(t('timewarp.chord_bound', { chord }));
  await ditto.refresh();
  rerender();
};

// Stop buttons on this page, shown while a replay or warp can be stopped.
const stopButtons = new Set();
const showStop = (on) => { for (const b of stopButtons) b.hidden = !on; };

function stopButton() {
  const b = h('button.btn.danger-soft', { type: 'button', hidden: true, onClick: () => tw('stop').catch((e) => ditto.toast(String(e))) }, svg(icons.stop, 12), ` ${t('timewarp.stop_replay')}`);
  stopButtons.add(b);
  ditto.onLeave(() => stopButtons.delete(b));
  return b;
}

function liveStrip() {
  const state = h('span.tw-state', t('timewarp.ready'));
  const bar = h('div.tw-bar', h('span'));
  const box = h('div.card.tw-live', { 'data-part': 'timewarp-live' },
    h('div.col', { style: { gap: '6px', flex: 1 } },
      h('div.row', { style: { justifyContent: 'space-between' } }, h('h2.title', t('timewarp.live')), h('div.row', { style: { gap: '10px' } }, state, stopButton())),
      bar),
  );
  tw('status').then((s) => showStop(!!s.stoppable)).catch(() => {});
  ditto.onPage('timewarp:state', (s) => {
    box.dataset.phase = s.phase;
    showStop(!!s.stoppable);
    const names = { idle: t('timewarp.ready_your_voice_is_live'), holding: t('timewarp.key_held_secs_s_captured', { secs: s.secs.toFixed(1) }), processing: t('timewarp.warping'), playing: t('timewarp.playing_back') };
    state.textContent = (s.test && s.phase === 'holding' ? t('timewarp.testing_secs', { secs: s.secs.toFixed(1) }) : names[s.phase]) ?? s.phase;
    // The live button lets go by itself when the hold ends (max length reached).
    if (s.phase !== 'holding' && ui.liveBtn?.getAttribute('aria-pressed') === 'true') {
      ui.liveBtn.setAttribute('aria-pressed', 'false');
      ui.liveBtn.textContent = t('timewarp.live_start');
    }
    const lvl = Math.max(0, Math.min(1, (20 * Math.log10(s.level + 1e-6) + 60) / 60));
    bar.firstChild.style.width = s.phase === 'holding' ? `${lvl * 100}%` : s.phase === 'playing' ? '100%' : '0%';
  });
  return box;
}

function slotCard(s) {
  const key = ditto.hotkeyFor(`timewarp.hold.${s.id}`);
  return h('button.tw-slot', { type: 'button', 'aria-pressed': String(ui.selected === s.id), onClick: () => { ui.selected = s.id; rerender(); } },
    key ? h('span.keycap', key) : h('span.keycap.unset', t('timewarp.no_key')),
    h('span.col', { style: { gap: '2px', flex: 1, minWidth: 0, alignItems: 'flex-start' } }, h('span.tw-name', s.name), h('span.muted', { style: { fontSize: '12px' } }, summary(s))),
    h('span.tw-speed', { class: s.speed > 1 ? 'fast' : s.speed < 1 ? 'slow' : '' }, fmtSpeed(s.speed)));
}

function editor(s, save) {
  const action = `timewarp.hold.${s.id}`;
  const key = ditto.hotkeyFor(action);
  const speedVal = h('span.mono', fmtSpeed(s.speed));
  const speed = h('input', { type: 'range', min: 0, max: 1, step: 0.001, value: toPos(s.speed), 'aria-label': t('common.speed'), style: { '--fill': `${toPos(s.speed) * 100}%` },
    onInput: (e) => { const v = Math.round(fromPos(Number(e.target.value)) * 100) / 100; speedVal.textContent = fmtSpeed(v); e.target.style.setProperty('--fill', `${e.target.value * 100}%`); },
    onChange: (e) => save({ speed: Math.round(fromPos(Number(e.target.value)) * 100) / 100 }),
    onDblclick: () => save({ speed: 1 }) });
  const row = (label, control) => h('label.row', { style: { justifyContent: 'space-between', minHeight: '36px' } }, h('span', label), control);
  // Test: hold the button, hear the result yourself; the mic is left alone.
  const test = h('button.btn.tw-test', { type: 'button', title: t('timewarp.test_tip') }, t('timewarp.hold_to_test'));
  const testAt = (pressed) => tw('test', { id: s.id, pressed }).catch((e) => ditto.toast(String(e)));
  test.addEventListener('pointerdown', (e) => { test.setPointerCapture(e.pointerId); test.classList.add('on'); testAt(true); });
  test.addEventListener('pointerup', () => { test.classList.remove('on'); testAt(false); });
  // Live: click to start (others hear the result, like the hotkey), click again to play it back.
  const live = h('button.btn.primary.tw-test', { type: 'button', title: t('timewarp.live_tip'), 'aria-pressed': 'false', onClick: () => {
    const on = live.getAttribute('aria-pressed') !== 'true';
    live.setAttribute('aria-pressed', String(on));
    live.textContent = on ? t('timewarp.live_stop') : t('timewarp.live_start');
    api.call('run_action', { action, pressed: on });
  } }, t('timewarp.live_start'));
  ui.liveBtn = live;

  return h('section.card.tw-editor', { 'data-part': 'timewarp-editor' },
    h('div.row', { style: { justifyContent: 'space-between', alignItems: 'flex-start' } },
      h('div.col', { style: { gap: '6px', flex: 1, minWidth: 0 } },
        h('input.input.tw-title', { value: s.name, 'aria-label': t('timewarp.binding_name'), onChange: (e) => save({ name: e.target.value || t('timewarp.binding') }) }),
        h('div.row', { style: { gap: '8px' } }, h('span.muted', { style: { fontSize: '13px' } }, t('timewarp.hold')), hotkeyPicker(action, key, rebound, { emptyText: t('timewarp.no_key_yet') }))),
      h('div.col.tw-buttons', test, live)),
    h('div.col', { style: { gap: '8px' } },
      h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('common.speed')), speedVal),
      speed,
      h('div.row.mono.muted', { style: { justifyContent: 'space-between', fontSize: '11px' } }, h('span', '0.25×'), h('span', '1×'), h('span', '4×'))),
    h('div.col', { style: { gap: '8px' } },
      h('span.label', t('timewarp.pitch')),
      segmented(PITCH, s.pitch, (v) => save({ pitch: v }), t('timewarp.pitch_mode')),
      h('span.muted', { style: { fontSize: '13px' } }, PITCH_HELP[s.pitch]),
      s.pitch === 'custom'
        ? h('label.col', { style: { gap: '4px' } }, h('span.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, h('span.muted', t('timewarp.pitch')), h('span.mono', `${s.semitones > 0 ? '+' : ''}${s.semitones} st`)),
            h('input', { type: 'range', min: -12, max: 12, step: 1, value: s.semitones, 'aria-label': t('timewarp.pitch_in_semitones'), style: { '--fill': `${((s.semitones + 12) / 24) * 100}%` }, onChange: (e) => save({ semitones: Number(e.target.value) }) }))
        : null),
    h('div.col', { style: { gap: '2px' } },
      row(t('timewarp.trim_silence_and_shorten_pauses'), switchEl(s.trim, (v) => save({ trim: v }), t('common.trim_silence'))),
      row(t('timewarp.play_in_reverse'), switchEl(s.reverse, (v) => save({ reverse: v }), t('timewarp.reverse'))),
      row(t('timewarp.apply_current_voice_preset'), switchEl(s.with_fx, (v) => save({ with_fx: v }), t('timewarp.apply_preset')))),
    h('div.col', { style: { gap: '8px' } },
      h('span.label', t('timewarp.if_i_talk_during_playback')),
      segmented(TALK, s.talk, (v) => save({ talk: v }), t('timewarp.if_i_talk_during_playback'))),
    h('label.col', { style: { gap: '4px' } },
      h('span.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, h('span.muted', t('timewarp.max_hold_length')), h('span.mono', `${s.max_secs} s`)),
      h('input', { type: 'range', min: 5, max: 120, step: 5, value: s.max_secs, 'aria-label': t('timewarp.max_hold_length'), style: { '--fill': `${((s.max_secs - 5) / 115) * 100}%` }, onChange: (e) => save({ max_secs: Number(e.target.value) }) })),
    h('div.row', { style: { justifyContent: 'flex-end' } },
      h('button.btn.danger', { type: 'button', onClick: async () => { if (await confirmBox(t('timewarp.delete_name_confirm', { name: s.name }), t('timewarp.its_hotkey_stops_working'))) { await tw('delete_slot', { id: s.id }); await api.call('bind', { action, chord: null }); ui.selected = null; await ditto.refresh(); rerender(); } } }, t('timewarp.delete_binding'))),
  );
}

ditto.registerPage({
  id: 'timewarp',
  title: t('timewarp.title'),
  icon: icons.clock,
  section: 'modules',
  order: 20,
  async render(body) {
    const cfg = await tw('settings');
    if (!cfg.slots.some((s) => s.id === ui.selected)) ui.selected = cfg.slots[0]?.id ?? null;
    const sel = cfg.slots.find((s) => s.id === ui.selected);
    const save = async (patch) => {
      await tw('save_slot', { slot: { ...sel, ...patch } });
      await ditto.refresh();
      rerender();
    };
    const replayKey = ditto.hotkeyFor('timewarp.replay');
    const replayAs = h('select.input.sm', { 'aria-label': t('timewarp.play_back_as'), onChange: (e) => tw('set_replay_slot', { id: e.target.value || null }) },
      h('option', { value: '', selected: !cfg.replay_slot }, t('timewarp.as_said')),
      cfg.slots.map((s) => h('option', { value: s.id, selected: cfg.replay_slot === s.id }, s.name)));
    const clipKey = ditto.hotkeyFor('library.clip_that');
    body.append(
      h('p.muted', { style: { margin: '-6px 0 18px', fontSize: '15px' } }, t('timewarp.hold_key_to_go_silent')),
      ditto.routeNotice('timewarp', t('timewarp.replays')),
      h('div.tw-layout',
        h('div.col', { style: { gap: 'var(--gap)', minWidth: 0 } },
          liveStrip(),
          h('div.col', { style: { gap: '8px' } },
            h('div.row', { style: { justifyContent: 'space-between' } }, h('h2.title', t('timewarp.bindings')),
              h('button.btn.sm', { type: 'button', onClick: async () => { const s = await tw('save_slot', { slot: { name: t('timewarp.new_binding'), speed: 1.5 } }); ui.selected = s.id; await ditto.refresh(); rerender(); } }, svg(icons.plus, 12), ` ${t('timewarp.new_binding')}`)),
            cfg.slots.map(slotCard)),
          h('section.card.col', { style: { gap: '10px' }, 'data-part': 'timewarp-replay' },
            h('h2.title', t('timewarp.replay_clip_that')),
            h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('timewarp.ditto_keeps_last_replay_secs', { replay_secs: cfg.replay_secs })),
            h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('timewarp.play_back_as')), replayAs),
            h('div.row', { style: { justifyContent: 'space-between' } }, h('span', t('timewarp.replay_key')), hotkeyPicker('timewarp.replay', replayKey, rebound)),
            h('div.row.wrap',
              h('button.btn', { type: 'button', onClick: () => tw('replay').catch((e) => ditto.toast(String(e))) }, svg(icons.play, 12), ` ${t('timewarp.replay_last_secs', { secs: cfg.replay_secs })}`),
              stopButton(),
              h('button.btn', { type: 'button', onClick: () => api.module('library', 'clip_that').catch((e) => ditto.toast(String(e))) }, t('timewarp.save_to_library'), clipKey ? h('span.keycap', { style: { marginLeft: '6px' } }, clipKey) : null)))),
        sel ? editor(sel, save) : h('div.empty', t('timewarp.add_binding_to_get_started'))),
    );
  },
});
