// Vocoder page: song deck, melody lane, band meters and vocoder controls.

import { h, clear, svg, icons, debounce } from '../dom.js';
import { switchEl, segmented, confirmBox, prompt, paramControl } from '../controls.js';
import { t } from '../i18n.js';
import { ditto, rerender } from '../app.js';

const api = ditto.api;
const voc = (cmd, args) => api.module('vocoder', cmd, args);
const ui = { status: null, melody: [], melodyFor: null, menu: null };

const MODES = [
  ['classic', t('vocoder.classic')],
  ['synth', t('vocoder.synth_from_melody')],
  ['follow', t('vocoder.melody_follow')],
];
const MODE_TAG = {
  classic: t('vocoder.classic_vocoder_song_is_carrier'),
  synth: t('vocoder.synth_carrier_your_words_songs'),
  follow: t('vocoder.melody_follow_you_sing_lead'),
};

const fmt = (s) => `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, '0')}`;

function badges(s) {
  const b = [];
  if (s.has_midi) b.push(t('vocoder.midi'));
  if (s.melody_notes) b.push(s.melody_source === 'midi' ? t('vocoder.midi_melody') : t('vocoder.melody_found'));
  else b.push(t('vocoder.no_melody_yet'));
  if (s.stereo) b.push('stereo');
  if (!s.has_audio) b.push(t('vocoder.midi_only'));
  return b;
}

function songList(songs) {
  return h('aside.voc-songs',
    h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('vocoder.songs')), h('button.btn.sm', { type: 'button', onClick: () => voc('import') }, svg(icons.plus, 12), ` ${t('vocoder.import_audio_midi')}`)),
    songs.length
      ? songs.map((s) => h('div.voc-song', { class: s.loaded ? 'on' : '', 'aria-busy': s.loading ? 'true' : null, onContextmenu: (e) => { e.preventDefault(); songMenu(s); } },
          h('button.voc-song-main', { type: 'button', onClick: async () => { await voc('select', { id: s.id }); } },
            h('span.voc-song-title', s.title, s.loading ? h('span.muted', ` ${t('vocoder.loading')}`) : null),
            h('span.row.wrap', { style: { gap: '4px' } }, h('span.mono.muted', { style: { fontSize: '11px', marginRight: '4px' } }, fmt(s.secs).replace(/\.\d$/, '')), badges(s).map((badge) => h('span.badge', badge)))),
          h('button.icon-btn.more', { type: 'button', 'aria-label': t('vocoder.more_for_title', { title: s.title }), onClick: () => songMenu(s) }, '⋯')))
      : h('div.empty', t('vocoder.import_song_mp3_wav_ogg')),
    h('p.muted', { style: { fontSize: '12px', margin: '8px 0 0' } }, t('vocoder.no_vocals_melody_comes_from')));
}

async function songMenu(s) {
  let tracks = [];
  if (s.has_midi) {
    try {
      tracks = await voc('tracks', { id: s.id });
    } catch { /* ignore */ }
  }
  const dlg = h('dialog', { style: { maxWidth: '440px' } },
    h('h2', s.title),
    h('div.col', { style: { gap: '10px' } },
      tracks.length
        ? h('label.col', { style: { gap: '6px' } }, h('span.muted', { style: { fontSize: '12px' } }, t('vocoder.melody_track_from_midi_file')),
            h('select.input', { 'aria-label': t('vocoder.melody_track'), onChange: async (e) => { await voc('set_track', { id: s.id, track: Number(e.target.value) }); ditto.toast(t('vocoder.melody_track_changed')); } },
              tracks.filter((trk) => !trk.drums).map((trk) => h('option', { value: trk.index, selected: trk.index === s.midi_track }, t('vocoder.name_notes_notes', { name: trk.name, notes: trk.notes })))))
        : null,
      s.has_audio ? h('button.btn', { type: 'button', onClick: async () => { dlg.close(); await voc('extract_melody', { id: s.id }); ditto.toast(t('vocoder.listening_for_melody')); } }, s.melody_source === 'audio' ? t('vocoder.find_melody_again') : t('vocoder.find_melody_in_audio')) : null,
      h('button.btn', { type: 'button', onClick: async () => { dlg.close(); const title = await prompt(t('vocoder.rename_song'), s.title); if (title) await voc('rename', { id: s.id, title: title }); } }, t('common.rename')),
      h('button.btn.danger', { type: 'button', onClick: async () => { dlg.close(); if (await confirmBox(t('vocoder.delete_title_confirm', { title: s.title }), t('vocoder.its_files_are_removed_from'))) await voc('delete', { id: s.id }); } }, t('common.delete'))),
    h('div.row', { style: { justifyContent: 'flex-end', marginTop: '12px' } }, h('button.btn', { type: 'button', onClick: () => dlg.close() }, t('common.close'))));
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  dlg.showModal();
}

// ---------------------------------------------------------------- deck

const els = {};

function drawLane() {
  const c = els.lane;
  if (!c) return;
  const ctx = c.getContext('2d');
  const dpr = window.devicePixelRatio || 1;
  const w = c.clientWidth;
  const hh = c.clientHeight;
  if (c.width !== w * dpr) {
    c.width = w * dpr;
    c.height = hh * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, hh);
  const st = ui.status;
  const pos = st?.pos ?? 0;
  const before = 2;
  const after = 6;
  const t0 = pos - before;
  const px = w / (before + after);
  const notes = ui.melody.filter((n) => n.end > t0 && n.start < pos + after);
  const keys = notes.map((n) => n.key);
  const lo = Math.min(...keys, 60) - 2;
  const hi = Math.max(...keys, 72) + 2;
  const y = (k) => hh - 8 - ((k - lo) / (hi - lo)) * (hh - 16);
  const css = getComputedStyle(document.documentElement);
  ctx.strokeStyle = css.getPropertyValue('--line').trim();
  for (let k = Math.ceil(lo); k <= hi; k++) {
    if (k % 12 === 0) {
      ctx.beginPath();
      ctx.moveTo(0, y(k));
      ctx.lineTo(w, y(k));
      ctx.stroke();
    }
  }
  const accent = css.getPropertyValue('--accent').trim();
  for (const n of notes) {
    const x0 = (n.start - t0) * px;
    const x1 = (n.end - t0) * px;
    ctx.fillStyle = n.start <= pos && pos < n.end ? accent : n.end < pos ? accent : css.getPropertyValue('--line-3').trim();
    ctx.globalAlpha = n.end < pos ? 0.35 : 1;
    ctx.fillRect(x0 + 1, y(n.key) - 4, Math.max(2, x1 - x0 - 2), 8);
    ctx.globalAlpha = 1;
  }
  // Your pitch (melody follow).
  if (st?.pitch > 0) {
    const k = 69 + 12 * Math.log2(st.pitch / 440);
    let kk = k;
    if (st.target > 0) {
      while (kk - st.target > 6) kk -= 12;
      while (st.target - kk > 6) kk += 12;
    }
    ctx.fillStyle = css.getPropertyValue('--info').trim();
    ctx.beginPath();
    ctx.arc(before * px, y(kk), 5, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.strokeStyle = css.getPropertyValue('--text').trim();
  ctx.beginPath();
  ctx.moveTo(before * px, 0);
  ctx.lineTo(before * px, hh);
  ctx.stroke();
  if (!ui.melody.length) {
    ctx.fillStyle = css.getPropertyValue('--muted').trim();
    ctx.font = '13px Barlow, sans-serif';
    ctx.fillText(t('vocoder.no_melody_for_this_song'), 12, hh / 2);
  }
}

function updateStatus(st) {
  ui.status = st;
  if (!els.time) return;
  els.time.textContent = `${fmt(st.pos)} / ${fmt(st.secs)}`;
  els.fill.style.width = `${st.secs ? Math.min(100, (st.pos / st.secs) * 100) : 0}%`;
  // Only swap the icon when the state changes: replacing it under the
  // pointer between press and release swallows the click.
  if (els.play.dataset.playing !== String(!!st.playing)) {
    els.play.dataset.playing = String(!!st.playing);
    els.play.replaceChildren(svg(st.playing ? icons.stop : icons.play, 22));
    els.play.setAttribute('aria-label', st.playing ? t('vocoder.pause') : t('vocoder.play'));
  }
  els.loop.textContent = st.loop ? t('vocoder.loop_range', { a: fmt(st.loop[0]), b: fmt(st.loop[1]) }) : t('vocoder.no_loop');
  if (els.loopRange) {
    els.loopRange.style.display = st.loop && st.secs ? 'block' : 'none';
    if (st.loop && st.secs) {
      els.loopRange.style.left = `${(st.loop[0] / st.secs) * 100}%`;
      els.loopRange.style.width = `${((st.loop[1] - st.loop[0]) / st.secs) * 100}%`;
    }
  }
  const bars = els.bands.children;
  if (bars.length !== st.bands.length) {
    clear(els.bands);
    st.bands.forEach(() => els.bands.append(h('span')));
  }
  st.bands.forEach((v, i) => {
    const pct = Math.max(2, Math.min(100, ((20 * Math.log10(v + 1e-6) + 60) / 50) * 100));
    bars[i].style.height = `${pct}%`;
  });
  drawLane();
}

function deck(cfg, song) {
  els.time = h('span.mono', '0:00.0 / 0:00.0');
  els.fill = h('span.voc-fill');
  els.loopRange = h('span.voc-loop');
  els.play = h('button.voc-play', { type: 'button', 'aria-label': t('vocoder.play'), onClick: () => voc('toggle').catch((e) => ditto.toast(String(e))) }, svg(icons.play, 22));
  els.loop = h('span.mono.muted');
  els.lane = h('canvas.voc-lane', { 'aria-label': t('vocoder.melody_lane') });
  els.bands = h('div.voc-bands');
  let loopA = null;
  const bar = h('div.voc-bar', { title: t('vocoder.click_to_jump'), onClick: (e) => {
    const r = e.currentTarget.getBoundingClientRect();
    const secs = ((e.clientX - r.left) / r.width) * (ui.status?.secs ?? 0);
    voc('seek', { secs });
  } }, els.loopRange, els.fill);
  return h('section.card.voc-deck', { 'data-part': 'vocoder-deck' },
    h('span.label', { style: { color: 'var(--accent)' } }, MODE_TAG[cfg.mode]),
    h('h2.display', { style: { margin: '2px 0 10px', fontSize: '34px' } }, song?.title ?? t('vocoder.no_song_picked')),
    h('div.row', { style: { gap: '14px' } },
      els.play,
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('vocoder.restart'), title: t('vocoder.restart'), onClick: () => api.call('run_action', { action: 'vocoder.restart' }) }, svg(icons.left, 16)),
      h('div.col', { style: { flex: 1, gap: '6px' } }, bar, h('div.row', { style: { justifyContent: 'space-between', fontSize: '12px' } }, els.time, els.loop))),
    h('div.row.wrap', { style: { gap: '8px', marginTop: '10px' } },
      h('span.label', t('vocoder.loop_a_b')),
      h('button.btn.sm', { type: 'button', onClick: () => { loopA = ui.status?.pos ?? 0; ditto.toast(t('vocoder.a_set_now_b', { time: fmt(loopA) })); } }, t('vocoder.set_a')),
      h('button.btn.sm', { type: 'button', onClick: () => { if (loopA == null) return ditto.toast(t('vocoder.set_first')); voc('set_loop', { a: loopA, b: ui.status?.pos ?? 0 }); } }, t('vocoder.set_b')),
      h('button.btn.sm', { type: 'button', onClick: () => { loopA = null; voc('set_loop', {}); } }, t('common.clear')),
      h('span.grow'),
      h('label.row', { style: { gap: '6px', fontSize: '12px' } }, h('span.muted', t('common.speed')),
        h('select.input.sm', { 'aria-label': t('vocoder.playback_speed'), onChange: (e) => voc('set_settings', { speed: Number(e.target.value) }) }, [0.5, 0.75, 0.9, 1, 1.1, 1.25, 1.5, 2].map((v) => h('option', { value: v, selected: Math.abs(cfg.speed - v) < 0.001 }, `${v.toFixed(2)}×`))))),
    h('div.col', { style: { gap: '6px', marginTop: '16px' } },
      h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('vocoder.melody_lane')), h('span.muted', { style: { fontSize: '12px' } }, h('span', { style: { color: 'var(--accent)' } }, '■'), ` ${t('vocoder.melody')}  `, h('span', { style: { color: 'var(--info)' } }, '●'), ` ${t('vocoder.your_pitch')}`)),
      els.lane),
    h('div.col', { style: { gap: '6px', marginTop: '16px' } },
      h('div.row', { style: { justifyContent: 'space-between' } }, h('span.label', t('vocoder.bands_your_voice_shaping_carrier')), h('span.mono.muted', { style: { fontSize: '11px' } }, t('vocoder.n_80_hz_8_khz'))),
      els.bands),
  );
}

const pending = {};
const flush = debounce(() => {
  const patch = { ...pending };
  for (const k of Object.keys(pending)) delete pending[k];
  voc('set_settings', patch);
}, 80);

function controls(cfg, snap) {
  const set = (patch) => {
    Object.assign(pending, patch);
    flush();
  };
  const slider = (label, key, min, max, step, unit, fmtv = (v) => v) => paramControl({ type: 'float', name: label, min, max, default: cfg[key], unit, step }, cfg[key], (v) => set({ [key]: v }));
  const musicBus = snap.buses.find((b) => b.id === 'vocoder.music');
  const vocBus = snap.buses.find((b) => b.id === 'vocoder');
  const busLevel = (label, bus) => bus ? paramControl({ type: 'float', name: label, min: -24, max: 12, default: 0, unit: t('common.db') }, bus.gain_db, debounce((v) => api.call('set_bus', { id: bus.id, state: { gain_db: v, mute: bus.mute, to_mic: bus.to_mic, to_ear: bus.to_ear } }), 60)) : null;
  const row = (label, control) => h('label.row', { style: { justifyContent: 'space-between', minHeight: '36px' } }, h('span', label), control);
  return h('aside.card.voc-controls', { 'data-part': 'vocoder-controls' },
    cfg.mode === 'classic' ? h('div.col', { style: { gap: '8px' } }, h('span.label', t('vocoder.carrier')), segmented([['mix', t('vocoder.full_mix')], ['inst', t('vocoder.quick_instrumental')]], cfg.carrier, async (v) => { await voc('set_settings', { carrier: v }); rerender(); }, t('vocoder.carrier')),
      h('span.muted', { style: { fontSize: '12px' } }, cfg.carrier === 'inst' ? t('vocoder.cancels_centre_panned_vocals_stereo') : t('vocoder.whole_song_shapes_your_voice'))) : null,
    h('div.col', { style: { gap: '8px' } }, h('span.label', t('vocoder.backing_track')), segmented([['song', t('vocoder.song_audio')], ['midi', t('vocoder.midi_synth')], ['none', t('vocoder.none')]], cfg.backing, (v) => set({ backing: v }), t('vocoder.backing_track'))),
    h('div.param-grid', { style: { gridTemplateColumns: '1fr 1fr' } },
      cfg.mode !== 'follow' ? paramControl({ type: 'int', name: t('vocoder.bands'), min: 8, max: 64, default: 24, unit: '' }, cfg.bands, (v) => set({ bands: Math.round(v) })) : null,
      cfg.mode !== 'follow' ? slider(t('vocoder.formant'), 'formant', -6, 6, 0.5, 'bands') : null,
      cfg.mode !== 'follow' ? slider(t('vocoder.attack'), 'attack_ms', 1, 40, 1, 'ms') : null,
      cfg.mode !== 'follow' ? slider(t('common.release'), 'release_ms', 10, 300, 5, 'ms') : null,
      cfg.mode === 'follow' ? slider(t('vocoder.correction'), 'strength', 0, 1, 0.05, '%') : null,
      cfg.mode !== 'follow' ? slider(t('vocoder.consonants'), 'sibilance', 0, 1, 0.05, '%') : null,
      slider(t('vocoder.vocoder_level'), 'wet', 0, 1.5, 0.05, '%'),
      slider(t('vocoder.my_normal_voice'), 'dry', 0, 1, 0.05, '%'),
      slider(t('vocoder.music_level'), 'music', 0, 1.5, 0.05, '%'),
      busLevel(t('vocoder.vocoder_output'), vocBus),
      busLevel(t('vocoder.song_output'), musicBus)),
    h('div.col', { style: { gap: '2px' } },
      row(t('vocoder.others_hear_song_too'), switchEl(musicBus?.to_mic ?? true, async (on) => { if (musicBus) await api.call('set_bus', { id: 'vocoder.music', state: { ...musicBus, to_mic: on } }); ditto.refresh(); }, t('vocoder.others_hear_song'))),
      row(t('vocoder.replace_my_normal_voice_while'), switchEl(cfg.replace_voice, (on) => set({ replace_voice: on }), t('vocoder.replace_voice'))),
      row(t('vocoder.ignore_quiet_room_noise'), switchEl(cfg.gate, (on) => set({ gate: on }), t('vocoder.noise_gate'))),
      row(t('vocoder.keep_it_as_loud_as'), switchEl(cfg.auto_level, (on) => set({ auto_level: on }), t('vocoder.auto_level')))),
    h('div.row.wrap', { style: { gap: '6px' } },
      ['vocoder.toggle', 'vocoder.hold', 'vocoder.next'].map((a) => {
        const k = ditto.hotkeyFor(a);
        const names = { 'vocoder.toggle': t('vocoder.play_pause'), 'vocoder.hold': t('vocoder.hold_to_sing'), 'vocoder.next': t('vocoder.next_song') };
        return h('span.chip', names[a], k ? h('span.keycap', { style: { marginLeft: '6px' } }, k) : null);
      }),
      h('button.btn.sm', { type: 'button', onClick: () => { ditto.navigate('settings'); } }, t('vocoder.set_hotkeys'))),
  );
}

ditto.registerPage({
  id: 'vocoder',
  title: t('vocoder.title'),
  icon: icons.music,
  section: 'modules',
  order: 30,
  async render(body) {
    const [songs, cfg, st] = await Promise.all([voc('list'), voc('settings'), voc('status')]);
    const song = songs.find((s) => s.loaded) ?? songs.find((s) => s.loading);
    if (song && ui.melodyFor !== song.id + song.melody_notes) {
      ui.melody = await voc('melody', { id: song.id });
      ui.melodyFor = song.id + song.melody_notes;
    } else if (!song) {
      ui.melody = [];
    }
    body.append(
      ditto.routeNotice('vocoder', t('vocoder.the_vocoder')),
      h('div.row', { style: { marginBottom: '16px', gap: '12px' }, 'data-part': 'vocoder-mode' }, segmented(MODES, cfg.mode, async (v) => { await voc('set_settings', { mode: v }); rerender(); }, t('vocoder.vocoder_mode')),
        h('span.muted', { style: { fontSize: '13px' } }, { classic: t('vocoder.robot_voice_song_itself_sings'), synth: t('vocoder.cleanest_sound_synth_plays_melody'), follow: t('vocoder.your_own_voice_pulled_onto') }[cfg.mode])),
      h('div.voc-layout', songList(songs), deck(cfg, song), controls(cfg, ditto.state)),
    );
    updateStatus(st);
    ditto.onPage('vocoder:status', updateStatus);
    ditto.onPage('vocoder:songs', () => rerender());
    ditto.onPage('vocoder:melody_progress', (p) => { if (els.loop) els.loop.textContent = t('vocoder.finding_melody', { percent: Math.round(p.progress * 100) }); });
    const ro = new ResizeObserver(drawLane);
    ro.observe(els.lane);
  },
});
