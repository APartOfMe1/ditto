// Settings → Controllers & remote: MIDI learn, Stream Deck and the phone remote.

import { h, svg, icons } from '../dom.js';
import { switchEl } from '../controls.js';
import { t } from '../i18n.js';
import { ditto, rerender } from '../app.js';

const api = ditto.api;

function targetOptions(snap) {
  const groups = { Actions: snap.actions.map((a) => [a.id, a.name]) };
  groups[t('controllers.volume_knob_or_fader')] = snap.buses.map((b) => [`bus:${b.id}`, t('controllers.name_volume', { name: b.name })]);
  const fx = [];
  for (const slot of snap.chain) {
    const info = snap.effects.find((e) => e.id === slot.effect);
    for (const p of info?.params ?? []) if (p.type !== 'bool' && p.type !== 'enum') fx.push([`param:${slot.effect}:${p.id}`, `${info.name} · ${p.name}`]);
  }
  if (fx.length) groups[t('controllers.effect_settings_in_this_preset')] = fx;
  return groups;
}

function targetName(snap, t) {
  for (const list of Object.values(targetOptions(snap))) {
    const f = list.find(([id]) => id === t);
    if (f) return f[1];
  }
  return t;
}

async function save(controls) {
  return api.call('set_controls', { controls });
}

ditto.registerSettings({
  id: 'controls',
  title: t('controllers.controllers_remote'),
  order: 20,
  async render(box, snap) {
    snap = snap ?? ditto.state;
    const c = structuredClone(snap.settings.controls);
    const [midi, remote] = await Promise.all([api.call('midi_status'), api.call('remote_info')]);

    // ------------------------------------------------ MIDI
    let learning = null;
    const learnBtn = (b, i) => h('button.btn.sm', { type: 'button', onClick: async (e) => {
      learning = i;
      e.target.textContent = t('controllers.move_control');
      await api.call('midi_learn', { on: true });
    } }, b.msg ? b.msg.replace('note:', `${t('controllers.note')} `).replace('cc:', `${t('controllers.cc')} `).replace('@', ` ${t('controllers.ch')} `) : t('controllers.learn'));
    ditto.onPage('midi:captured', async ({ msg }) => {
      if (learning == null) return;
      c.midi[learning].msg = msg;
      learning = null;
      await save(c);
      await ditto.refresh();
      rerender();
    });
    const groups = targetOptions(snap);
    const rows = c.midi.map((b, i) => h('div.hotkey-row',
      h('select.input.grow', { 'aria-label': t('controllers.what_it_controls'), onChange: async (e) => { b.target = e.target.value; await save(c); } },
        Object.entries(groups).map(([g, list]) => h('optgroup', { label: g }, list.map(([id, name]) => h('option', { value: id, selected: id === b.target }, name)))),
        groups.Actions.some(([id]) => id === b.target) || Object.values(groups).flat().some(([id]) => id === b.target) ? null : h('option', { value: b.target, selected: true }, targetName(snap, b.target))),
      learnBtn(b, i),
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('controllers.remove_binding'), onClick: async () => { c.midi.splice(i, 1); await save(c); await ditto.refresh(); rerender(); } }, svg(icons.x, 14))));

    const midiCard = h('div.card.col', { style: { gap: '12px' } },
      h('h2', t('controllers.midi_controller')),
      h('p.muted', { style: { margin: 0 } }, t('controllers.pads_and_keys_work_like')),
      h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('controllers.device')),
        h('select.input', { 'aria-label': t('controllers.midi_device'), onChange: async (e) => { c.midi_input = e.target.value || null; await save(c); await ditto.refresh(); rerender(); } },
          h('option', { value: '' }, t('common.off')),
          [...new Set([...(midi.inputs ?? []), ...(c.midi_input ? [c.midi_input] : [])])].map((n) => h('option', { value: n, selected: n === c.midi_input }, n)))),
      c.midi_input ? h('div', { class: midi.connected ? 'notice' : 'notice warn', style: { fontSize: '13px' } }, midi.connected ? t('controllers.connected_to_connected', { connected: midi.connected }) : (midi.error ?? t('controllers.not_connected'))) : null,
      midi.inputs?.length || c.midi_input ? null : h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('controllers.no_midi_devices_found_plug')),
      rows.length ? h('div.col', { style: { gap: '6px' } }, rows) : null,
      h('div.row', h('button.btn.sm', { type: 'button', disabled: !c.midi_input, onClick: async () => { c.midi.push({ msg: '', target: snap.actions[0]?.id ?? 'voice.bypass' }); await save(c); await ditto.refresh(); rerender(); } }, svg(icons.plus, 12), ` ${t('controllers.add_binding')}`)));

    // ------------------------------------------------ remote
    const copy = (text, what) => navigator.clipboard?.writeText(text).then(() => ditto.toast(t('controllers.what_copied', { what })));
    const remoteCard = h('div.card.col', { style: { gap: '12px' } },
      h('h2', t('controllers.stream_deck_phone_remote')),
      h('p.muted', { style: { margin: 0 } }, t('controllers.small_web_server_inside_ditto')),
      h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('controllers.turn_on_remote_control')), switchEl(c.remote_enabled, async (on) => { c.remote_enabled = on; await save(c); await ditto.refresh(); setTimeout(rerender, 300); }, t('controllers.remote_control'))),
      h('label.row', { style: { justifyContent: 'space-between' } }, h('div.col', { style: { gap: 0 } }, h('span', t('controllers.allow_my_phone_other_devices')), h('span.muted', { style: { fontSize: '12px' } }, t('controllers.off_only_programs_on_this'))),
        switchEl(c.remote_lan, async (on) => { c.remote_lan = on; await save(c); await ditto.refresh(); setTimeout(rerender, 300); }, t('controllers.allow_network'))),
      c.remote_enabled ? [
        remote.status?.error
          ? h('div.notice.warn', remote.status.error)
          : h('div.row', { style: { gap: '8px', fontSize: '13px' } }, h('span.led', { class: remote.status?.running ? 'on' : '' }), remote.status?.running ? t('controllers.remote_running', { port: c.remote_port }) : t('controllers.remote_starting')),
        h('div.hotkey-row', h('span.grow.mono', { style: { fontSize: '12px', wordBreak: 'break-all' } }, remote.url),
          h('button.btn.sm', { type: 'button', onClick: () => copy(remote.url, t('controllers.remote_link')) }, t('controllers.copy_link'))),
        h('details', h('summary', t('controllers.set_up_stream_deck_button')),
          h('ol.muted', { style: { fontSize: '13px', paddingLeft: '18px' } },
            h('li', t('controllers.install_free_web_requests_plugin')),
            h('li', t('controllers.drag_http_request_action_onto')),
            h('li', `${t('controllers.url')} `, h('span.mono', `${remote.base}/api/action/<action>?token=${remote.token}`), '. Replace <action> with one of the ids below.')),
          h('div.col', { style: { gap: '4px', maxHeight: '220px', overflow: 'auto' } }, snap.actions.map((a) => h('div.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, h('span', a.name), h('button.btn.sm.mono', { type: 'button', title: t('controllers.copy_url'), onClick: () => copy(`${remote.base}/api/action/${a.id}?token=${remote.token}`, t('controllers.action_url')) }, a.id)))),
          h('p.muted', { style: { fontSize: '12px' } }, t('controllers.for_hold_actions_add_pressed'))),
        h('div.row', { style: { gap: '8px' } },
          h('label.row', { style: { gap: '8px' } }, h('span.muted', t('controllers.port')), h('input.input', { type: 'number', min: 1024, max: 65535, value: c.remote_port, style: { width: '100px' }, 'aria-label': t('controllers.port'), onChange: async (e) => { c.remote_port = Number(e.target.value) || 17425; await save(c); await ditto.refresh(); setTimeout(rerender, 300); } })),
          h('span.grow'),
          h('button.btn.sm', { type: 'button', onClick: async () => { await api.call('remote_new_token'); await ditto.refresh(); setTimeout(rerender, 300); ditto.toast(t('controllers.new_token_old_links_and')); } }, t('controllers.new_token'))),
      ] : null);

    box.append(midiCard, remoteCard);
    // The server restarts in the background after a change: show how it went.
    ditto.onPage('remote:status', () => rerender());
  },
});
