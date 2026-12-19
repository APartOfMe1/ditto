// Media page: YouTube (through yt-dlp) and other programs' sound, played into
// Ditto's Media channels, with one queue for both.

import { h, clear, svg, icons } from '../dom.js';
import { t } from '../i18n.js';
import { ditto, rerender } from '../app.js';
import { segmented, switchEl, dragSource, dropTarget, hotkeyPicker, confirmBox } from '../controls.js';

const api = ditto.api;
const media = (cmd, args) => api.module('media', cmd, args);
const fail = (e) => ditto.toast(String(e?.message ?? e));
const run = (cmd, args) => media(cmd, args).catch(fail);

// Levels come in 0..1; show them on a -60..0 dB scale.
const levelPct = (x) => `${Math.max(0, Math.min(1, (20 * Math.log10(x + 1e-6) + 60) / 60)) * 100}%`;

export function fmtTime(s) {
  if (s == null || !Number.isFinite(s)) return '–:––';
  s = Math.max(0, Math.floor(s));
  const hh = Math.floor(s / 3600);
  const mm = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return hh ? `${hh}:${String(mm).padStart(2, '0')}:${ss}` : `${mm}:${ss}`;
}

let tab = 'youtube';
// Cue marks on the seek bar, redrawn by the cue card.
let drawMarks = () => {};
let lastQuery = '';
let lastResults = null;

// ---------------------------------------------------------------- YouTube

function toolsCard(info, onReady) {
  const bar = h('span.media-meter.wide', h('span'));
  const text = h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('media.ytdlp_needed'));
  const btn = h('button.btn.primary', { type: 'button', onClick: () => media('install_tools').then(draw).catch(fail) }, t('media.download'));
  const draw = (s) => {
    if (s.state === 'ready') return onReady(s);
    const busy = s.state === 'installing';
    btn.disabled = busy;
    bar.hidden = !busy;
    const pct = s.total ? (s.done / s.total) * 100 : 0;
    bar.firstChild.style.width = `${pct}%`;
    btn.textContent = busy ? t('media.downloading_pct', { pct: Math.round(pct) }) : s.error ? t('media.try_again') : t('media.download');
  };
  draw(info);
  ditto.onPage('media:tools', draw);
  return h('div.col', { style: { gap: '12px', alignItems: 'flex-start' } }, h('h2', t('media.youtube_needs_ytdlp')), text, bar, btn);
}

function resultRow(v) {
  const live = v.live;
  return h('div.media-result',
    h('span.media-dur.mono', live ? t('media.live') : fmtTime(v.duration)),
    h('span.col.grow', { style: { gap: '2px', minWidth: 0 } }, h('span.media-title', { title: v.title }, v.title), h('span.muted.media-sub', v.channel)),
    h('button.btn.sm', { type: 'button', disabled: live, title: live ? t('media.live_isnt_supported') : '', onClick: () => run('play_video', { video: v }) }, svg(icons.play, 12), ` ${t('media.play')}`),
    h('button.btn.sm', { type: 'button', disabled: live, onClick: () => run('add', { videos: [v] }).then(() => ditto.toast(t('media.added_count', { count: 1 }))) }, svg(icons.plus, 12), ` ${t('media.queue')}`));
}

function youtubePane(tools) {
  const pane = h('div.col', { style: { gap: '14px' } });
  const showSearch = (info) => {
    clear(pane);
    const results = h('div.col', { style: { gap: '4px' } });
    let token = 0;
    const input = h('input.input.grow', { type: 'search', placeholder: t('media.search_youtube'), value: lastQuery, 'aria-label': t('media.search_youtube') });
    const go = async () => {
      const q = input.value.trim();
      if (!q) return;
      lastQuery = q;
      token += 1;
      clear(results).append(h('div.empty', t('media.searching')));
      try {
        await media('search', { q, token });
      } catch (e) {
        clear(results);
        fail(e);
      }
    };
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(); });
    const draw = (list) => {
      lastResults = list;
      clear(results);
      if (!list.length) {
        results.append(h('div.empty', t('media.no_results')));
        return;
      }
      if (list.length > 1 && /^(https?:\/\/|www\.|youtu)/.test(lastQuery)) {
        results.append(h('div.row', { style: { justifyContent: 'flex-end' } },
          h('button.btn.sm', { type: 'button', onClick: () => run('add', { videos: list.filter((v) => !v.live) }).then(() => ditto.toast(t('media.added_count', { count: list.length }))) }, t('media.queue_all_count', { count: list.length }))));
      }
      results.append(...list.map(resultRow));
    };
    ditto.onPage('media:search', (r) => {
      if (r.token !== token) return;
      if (r.error) {
        clear(results).append(h('div.empty', r.error));
        return;
      }
      draw(r.results);
    });
    if (lastResults) draw(lastResults);
    pane.append(
      h('div.row', { style: { gap: '8px' } }, input, h('button.btn.primary', { type: 'button', onClick: go }, svg(icons.search, 14), ` ${t('media.search')}`)),
      h('span.muted', { style: { fontSize: '12px' } }, info.version ? t('media.ytdlp_version', { version: info.version }) : ''),
      results);
    if (!lastResults) setTimeout(() => input.focus(), 0);
  };
  if (tools.state === 'ready') showSearch(tools);
  else pane.append(toolsCard(tools, showSearch));
  return pane;
}

// ---------------------------------------------------------------- Web

const ytId = (url) => /(?:youtube\.com\/(?:watch\?(?:.*&)?v=|shorts\/)|youtu\.be\/)([\w-]{11})/.exec(url ?? '')?.[1] ?? null;
const exeName = (exe) => exe.replace(/\.exe$/i, '').replace(/^./, (c) => c.toUpperCase());
let webUrl = '';
let webTitle = '';
const stayed = new Set();

function webPane() {
  const addr = h('input.input.grow', { type: 'text', placeholder: t('media.address'), value: webUrl, 'aria-label': t('media.address'), spellcheck: false });
  const go = async () => {
    const v = addr.value.trim();
    if (!v) return;
    try {
      webUrl = await api.browser('browser_go', { url: v });
      addr.value = webUrl;
      addr.blur();
    } catch (e) {
      fail(e);
    }
  };
  addr.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(); });
  const nav = (op, icon, label) => h('button.btn.icon-btn', { type: 'button', 'aria-label': label, title: label, onClick: () => api.browser('browser_nav', { op }).catch(fail) }, svg(icon, 14));
  const banner = h('div.col', { style: { gap: '8px' } });
  const panel = h('div.media-web-panel', h('span.muted', t('media.web_placeholder')));

  const offerYoutube = (url) => {
    const id = ytId(url);
    clear(banner);
    if (!id || stayed.has(id)) return;
    banner.append(h('div.media-banner',
      h('span.grow', t('media.youtube_offer')),
      h('button.btn.sm.primary', { type: 'button', onClick: async () => {
        await api.browser('browser_nav', { op: 'pause' }).catch(() => {});
        const title = webTitle.replace(/ - YouTube$/, '') || url;
        run('play_video', { video: { id, url: `https://www.youtube.com/watch?v=${id}`, title, channel: '', duration: null, live: false } });
        clear(banner);
      } }, t('media.switch')),
      h('button.btn.sm', { type: 'button', onClick: () => { stayed.add(id); clear(banner); } }, t('media.stay_here'))));
  };
  const openOutside = async (url = webUrl) => {
    if (!url) return;
    try {
      const b = await api.browser('open_external', { url });
      if (b?.exe) {
        const name = exeName(b.exe);
        await media('add_app', { exe: b.exe, name, path: b.path, at: 0, play: true });
        ditto.toast(t('media.capturing_browser', { name }));
      }
    } catch (e) {
      fail(e);
    }
  };
  const offerOutside = (r) => {
    clear(banner).append(h('div.media-banner.warn',
      h('span.grow', t('media.site_wont_play_here')),
      h('button.btn.sm.primary', { type: 'button', onClick: () => openOutside(r.url || webUrl) }, t('media.open_it')),
      h('button.btn.sm', { type: 'button', onClick: () => clear(banner) }, t('media.dismiss'))));
  };
  ditto.onPage('browser:page', (p) => {
    if (p.url && p.url !== 'about:blank') {
      webUrl = p.url;
      if (document.activeElement !== addr) addr.value = p.url;
    }
    if (p.title != null) webTitle = p.title;
    offerYoutube(webUrl);
  });
  ditto.onPage('browser:opened', (p) => { webUrl = p.url; addr.value = p.url; });
  ditto.onPage('browser:blocked', offerOutside);

  // Keep the native panel over its placeholder.
  let shown = false;
  let placeFailed = false;
  let last = '';
  const place = (force = true) => {
    const r = panel.getBoundingClientRect();
    if (r.width < 20 || r.height < 20 || !panel.isConnected) return;
    const key = `${r.left},${r.top},${r.width},${r.height}`;
    if (!force && key === last) return;
    last = key;
    shown = true;
    api.browser('browser_show', { x: r.left, y: r.top, w: r.width, h: r.height }).catch((e) => {
      // Say why once, not on every resize.
      if (!placeFailed) fail(e);
      placeFailed = true;
    });
  };
  const ro = new ResizeObserver(place);
  ro.observe(panel);
  const onScroll = () => place();
  window.addEventListener('resize', place);
  document.addEventListener('scroll', onScroll, true);
  setTimeout(place, 0);
  // A banner or notice above it moves the panel without resizing it, so
  // also check where it is a few times a second.
  const follow = setInterval(() => place(false), 200);
  ditto.onLeave(() => {
    clearInterval(follow);
    ro.disconnect();
    window.removeEventListener('resize', place);
    document.removeEventListener('scroll', onScroll, true);
    if (shown) api.browser('browser_hide').catch(() => {});
  });

  const ads = h('label.row', { style: { gap: '8px', fontSize: '12px' } });
  const drawAds = (a) => clear(ads).append(switchEl(!!a?.on, (on) => run('set_adblock', { on }).then(drawAds), t('media.block_ads')), h('span', a?.busy ? t('media.getting_the_ad_blocker') : t('media.block_ads')));
  media('adblock').then(drawAds).catch(() => {});
  ditto.onPage('media:adblock', drawAds);

  // The page-level controls sit beside the tabs (see render) to leave the
  // panel as much room as possible.
  const bar = h('div.row', { style: { gap: '10px', flexWrap: 'wrap', alignItems: 'center' } },
    ads,
    h('button.btn.sm', { type: 'button', onClick: () => webUrl && run('add_web', { url: webUrl, title: webTitle }).then(() => ditto.toast(t('media.added_count', { count: 1 }))) }, svg(icons.plus, 12), ` ${t('media.add_to_queue')}`),
    h('button.btn.sm', { type: 'button', title: t('media.open_in_my_browser_hint'), onClick: () => openOutside() }, t('media.open_in_my_browser')));
  const body = h('div.col', { style: { gap: '10px' } },
    h('div.row', { style: { gap: '6px' } },
      nav('back', icons.left, t('media.back')), nav('forward', icons.right, t('media.forward')), nav('reload', icons.reload, t('media.reload')),
      addr,
      h('button.btn', { type: 'button', onClick: go }, t('media.go'))),
    banner,
    panel);
  return { bar, body };
}

// ---------------------------------------------------------------- App audio

function programRow(p, capturing) {
  const on = capturing && capturing.toLowerCase() === p.exe.toLowerCase();
  const detail = [p.exe, p.active ? t('media.playing') : t('media.quiet')].join(' · ');
  const meter = h('span.media-meter', h('span', { style: { width: levelPct(p.peak) } }));
  const main = h('button.media-app', {
    type: 'button',
    'aria-pressed': String(on),
    title: p.path ?? p.exe,
    onClick: async () => {
      try {
        if (on) await media('stop');
        else await media('capture', { exe: p.exe });
        rerender();
      } catch (e) {
        fail(e);
      }
    },
  },
  h('span.media-app-icon', { 'aria-hidden': 'true' }, (p.name[0] ?? '?').toUpperCase()),
  h('span.col.grow', { style: { gap: '2px', alignItems: 'flex-start', minWidth: 0 } }, h('span.media-app-name', p.name), h('span.muted', { style: { fontSize: '12px' } }, detail)),
  meter);
  const add = h('button.btn.sm', { type: 'button', title: t('media.add_to_queue'), onClick: () => run('add_app', { exe: p.exe, name: p.name, path: p.path }).then(() => ditto.toast(t('media.added_count', { count: 1 }))) }, svg(icons.plus, 12), ` ${t('media.queue')}`);
  return h('div.row', { style: { gap: '8px' } }, main, add);
}

function appsPane(list) {
  const box = h('div.col', { style: { gap: '6px' } });
  const draw = (res) => {
    clear(box);
    if (!res.programs.length) {
      box.append(h('div.empty', t('media.no_programs')));
      return;
    }
    box.append(...res.programs.map((p) => programRow(p, res.capturing)));
  };
  draw(list);
  // Keep the levels and the list current while the tab is open.
  const timer = setInterval(() => media('programs').then(draw).catch(() => {}), 1000);
  ditto.onLeave(() => clearInterval(timer));
  return h('div.col', { style: { gap: '14px' }, 'data-part': 'media-apps' },
    h('div.col', { style: { gap: '4px' } },
      h('h2', t('media.capture_a_program')),
      h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('media.its_sound_goes_to'))),
    box);
}

// ---------------------------------------------------------------- now playing

function nowPlaying(status) {
  const kind = h('span.label');
  const name = h('span.media-now-name');
  const sub = h('span.muted', { style: { fontSize: '12px' } });
  const meter = h('span.media-meter.wide', h('span'));
  const pos = h('span.mono.muted', { style: { fontSize: '12px' } });
  const dur = h('span.mono.muted', { style: { fontSize: '12px' } });
  const seek = h('input', { type: 'range', min: 0, max: 1, step: 0.1, value: 0, 'aria-label': t('media.position') });
  let dragging = false;
  seek.addEventListener('input', () => { dragging = true; pos.textContent = fmtTime(Number(seek.value)); seek.style.setProperty('--fill', `${(seek.value / seek.max) * 100}%`); });
  seek.addEventListener('change', () => { dragging = false; run('seek', { secs: Number(seek.value) }); });
  const marks = h('div.media-marks', { 'aria-hidden': 'true' });
  let lastDur = null;
  let lastCues = [];
  drawMarks = (cues = lastCues, d = lastDur) => {
    lastCues = cues;
    lastDur = d;
    clear(marks);
    if (!d) return;
    for (const c of cues) {
      const left = (c.start / d) * 100;
      const width = c.end != null ? Math.max(0.4, ((c.end - c.start) / d) * 100) : 0;
      marks.append(h('i', { title: c.name, style: { left: `${left}%`, width: width ? `${width}%` : null } }));
    }
  };
  const seekRow = h('div.col', { style: { gap: '4px' } }, h('div.media-seek', seek, marks), h('div.row', { style: { justifyContent: 'space-between' } }, pos, dur));

  const playBtn = h('button.btn.media-play', { type: 'button', 'aria-label': t('media.play'), onClick: () => run('pause', {}) });
  const tbtn = (label, content, cmd, args) => h('button.btn.sm', { type: 'button', 'aria-label': label, title: label, onClick: () => run(cmd, args) }, content);
  const back = tbtn(t('media.back_10'), t('media.minus_10'), 'skip', { secs: -10 });
  const fwd = tbtn(t('media.forward_10'), t('media.plus_10'), 'skip', { secs: 10 });
  const transport = h('div.row.media-transport',
    tbtn(t('media.previous'), svg(icons.prev, 14), 'prev'),
    back, playBtn, fwd,
    tbtn(t('media.next'), svg(icons.next, 14), 'next'),
    h('span.grow'),
    tbtn(t('media.stop'), svg(icons.stop, 12), 'stop'));

  const draw = (s) => {
    const src = s.source;
    kind.textContent = src === 'youtube' ? t('media.now_playing_youtube') : src === 'app' ? t('media.now_playing_app') : src === 'web' ? t('media.now_playing_web') : t('media.now_playing');
    clear(playBtn).append(svg(s.paused ? icons.play : icons.pause, 16));
    playBtn.setAttribute('aria-label', s.paused ? t('media.play') : t('media.pause'));
    if (!src) {
      name.textContent = t('media.nothing_playing');
      sub.textContent = t('media.nothing_playing_hint');
    } else if (src === 'youtube') {
      name.textContent = s.title;
      sub.textContent = s.error ? s.error : s.loading ? t('media.loading') : s.sub;
    } else if (src === 'web') {
      name.textContent = s.title;
      sub.textContent = s.running ? s.sub : t('media.waiting_for_browser');
    } else {
      name.textContent = s.title;
      sub.textContent = s.paused ? t('media.paused') : s.running ? t('media.capturing_exe', { exe: s.exe }) : t('media.waiting_for_name', { name: s.title });
    }
    const yt = src === 'youtube' || (src === 'web' && s.has && s.dur != null);
    seekRow.hidden = !yt;
    back.hidden = !yt;
    fwd.hidden = !yt;
    meter.hidden = src !== 'app' && src !== 'web';
    meter.firstChild.style.width = src === 'app' || src === 'web' ? levelPct(s.level ?? 0) : '0%';
    if (yt && !dragging) {
      const d = s.dur ?? Math.max(s.pos ?? 0, 1);
      seek.max = d;
      seek.value = s.pos ?? 0;
      seek.style.setProperty('--fill', `${((s.pos ?? 0) / d) * 100}%`);
      pos.textContent = fmtTime(s.pos);
      dur.textContent = fmtTime(s.dur);
      if (s.dur !== lastDur) drawMarks(src === 'youtube' ? lastCues : [], s.dur);
    }
  };
  draw(status);
  ditto.onPage('media:state', draw);
  return h('section.card.col', { style: { gap: '12px' }, 'data-part': 'media-now' },
    kind,
    h('div.col', { style: { gap: '2px', minWidth: 0 } }, name, sub),
    meter, seekRow, transport);
}

// ---------------------------------------------------------------- cue points

const modes = () => [['jump', t('media.mode_jump')], ['once', t('media.mode_once')], ['loop', t('media.mode_loop')]];

function cueRow(c, getPos) {
  const update = (patch) => run('update_cue', { id: c.id, patch });
  const range = c.end != null ? `${fmtTime(c.start)}–${fmtTime(c.end)}` : fmtTime(c.start);
  const name = h('input.input.media-cue-name', { type: 'text', value: c.name, 'aria-label': t('media.cue_name') });
  name.addEventListener('change', () => update({ name: name.value }));
  name.addEventListener('keydown', (e) => { if (e.key === 'Enter') name.blur(); });
  const mode = h('select.input.media-cue-mode', { 'aria-label': t('media.cue_mode') },
    modes().map(([v, label]) => h('option', { value: v, selected: v === c.mode }, label)));
  mode.addEventListener('change', () => update({ mode: mode.value }));
  const needsEnd = c.mode !== 'jump' && c.end == null;
  return h('div.media-cue', { 'data-mode': c.mode },
    h('div.row', { style: { gap: '6px' } },
      h('button.btn.sm.media-cue-go', { type: 'button', title: t('media.jump_there'), onClick: () => run('fire_cue', { id: c.id }) }, svg(icons.play, 10), ` ${range}`),
      name, mode,
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('media.delete_cue'), title: t('media.delete_cue'), onClick: () => run('delete_cue', { id: c.id }) }, svg(icons.x, 14))),
    h('div.row', { style: { gap: '6px', flexWrap: 'wrap' } },
      h('button.btn.sm', { type: 'button', onClick: () => update({ start: getPos() }) }, t('media.start_here')),
      h('button.btn.sm', { type: 'button', onClick: () => update({ end: getPos() }) }, t('media.end_here')),
      c.end != null ? h('button.btn.sm', { type: 'button', onClick: () => update({ end: null }) }, t('media.no_end')) : null,
      h('span.grow'),
      hotkeyPicker(`media.cue.${c.id}`, ditto.hotkeyFor(`media.cue.${c.id}`), async () => { await ditto.refresh(); redraw(); })),
    needsEnd ? h('span.muted', { style: { fontSize: '12px' } }, t('media.set_an_end')) : null);
  function redraw() { media('cues').then((r) => drawCuesNow?.(r)).catch(() => {}); }
}

let drawCuesNow = null;

function cuesCard(status) {
  let pos = status.pos ?? 0;
  let video = null;
  const list = h('div.col', { style: { gap: '8px' } });
  const addBtn = h('button.btn.sm', { type: 'button', onClick: () => run('add_cue') });
  const card = h('section.card.col', { style: { gap: '10px' }, 'data-part': 'media-cues' },
    h('div.row', { style: { justifyContent: 'space-between' } }, h('h2', t('media.cue_points')), addBtn),
    list,
    h('span.muted', { style: { fontSize: '12px' } }, t('media.cues_hint')));
  const draw = (r) => {
    video = r.video;
    clear(list);
    drawMarks(r.cues);
    if (!r.cues.length) list.append(h('div.empty', { style: { padding: '14px' } }, t('media.no_cues')));
    else list.append(...r.cues.map((c) => cueRow(c, () => Math.round(pos * 10) / 10)));
  };
  drawCuesNow = draw;
  const onState = (s) => {
    card.hidden = s.source !== 'youtube';
    if (s.source !== 'youtube') return;
    pos = s.pos ?? 0;
    addBtn.textContent = t('media.add_at_time', { time: fmtTime(pos) });
    if (s.video !== video) media('cues').then(draw).catch(() => {});
  };
  onState(status);
  ditto.onPage('media:state', onState);
  ditto.onPage('media:cues', draw);
  return card;
}

// ---------------------------------------------------------------- queue

function queueCard(q) {
  const list = h('div.col.media-queue', { style: { gap: '2px' } });
  const auto = h('label.row', { style: { gap: '8px', fontSize: '12px' } });
  const count = h('span.muted', { style: { fontSize: '12px' } });
  const link = h('input.input', { type: 'text', placeholder: t('media.paste_a_link'), 'aria-label': t('media.paste_a_link') });
  link.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' || !link.value.trim()) return;
    run('add_link', { q: link.value.trim() });
    link.value = '';
  });
  const row = (it, i, current) => {
    const status = it.kind === 'youtube'
      ? { ready: '', loading: t('media.downloading'), failed: t('media.couldnt_load'), live: t('media.live') }[it.status] ?? ''
      : '';
    const subText = [it.sub, status].filter(Boolean).join(' · ');
    const el = h('div.media-q', { 'aria-current': String(current), 'data-kind': it.kind },
      h('span.media-grip', { 'aria-hidden': 'true' }, '⋮⋮'),
      h('span.media-dot', { 'aria-hidden': 'true' }),
      h('button.media-q-main', { type: 'button', title: it.title, onClick: () => run('play', { id: it.id }) },
        h('span.media-title', it.title),
        h('span.muted.media-sub', subText)),
      it.kind === 'app' && it.canLaunch ? h('button.btn.sm', { type: 'button', title: t('media.launch'), onClick: () => run('launch', { id: it.id }) }, t('media.launch')) : null,
      it.kind === 'youtube' ? h('span.media-dur.mono', fmtTime(it.duration)) : null,
      h('button.btn.icon-btn', { type: 'button', 'aria-label': t('media.remove'), title: t('media.remove'), onClick: () => run('remove', { id: it.id }) }, svg(icons.x, 14)));
    dragSource(el, () => ({ label: it.title, id: it.id }));
    dropTarget(el, (item) => { if (item?.id != null && item.id !== it.id) run('move', { id: item.id, to: i }); });
    return el;
  };
  const draw = (s) => {
    clear(list);
    clear(auto).append(switchEl(s.auto, (on) => run('set_auto', { on }), t('media.auto_advance')), h('span', t('media.auto_advance')));
    count.textContent = s.adding ? t('media.looking_up') : '';
    if (!s.items.length) {
      list.append(h('div.empty', t('media.queue_is_empty')));
      return;
    }
    list.append(...s.items.map((it, i) => row(it, i, it.id === s.current)));
  };
  draw(q);
  ditto.onPage('media:queue', draw);
  return h('section.card.col', { style: { gap: '10px' }, 'data-part': 'media-queue' },
    h('div.row', { style: { justifyContent: 'space-between', gap: '8px' } }, h('h2', t('media.queue')), count, h('span.grow'), auto,
      h('button.btn.sm', { type: 'button', onClick: () => run('clear') }, t('media.clear'))),
    list,
    link);
}

// ---------------------------------------------------------------- page

ditto.registerPage({
  id: 'media',
  title: t('media.title'),
  icon: icons.speaker,
  section: 'modules',
  order: 35,
  async render(body) {
    const [status, queue, tools] = await Promise.all([media('status'), media('queue'), media('tools')]);
    const programs = tab === 'apps' ? await media('programs') : null;
    const web = tab === 'web' ? webPane() : null;
    const pane = tab === 'youtube' ? youtubePane(tools) : web ? web.body : appsPane(programs);
    const tabs = segmented([['youtube', t('media.tab_youtube')], ['web', t('media.tab_web')], ['apps', t('media.tab_apps')]], tab, (v) => { tab = v; rerender(); }, t('media.source'));
    body.append(
      ditto.routeNotice(tab === 'youtube' ? 'media_yt' : 'media', t('media.what'), tab === 'youtube' ? ['mic', 'ear'] : ['mic']),
      h('div.media-layout',
        h('section.card.col', { style: { gap: '16px', minWidth: 0 } },
          h('div.row', { style: { gap: '12px', flexWrap: 'wrap', alignItems: 'center', justifyContent: 'space-between' } }, h('div', { style: { flex: '0 1 480px', minWidth: '280px' } }, tabs), web?.bar ?? null),
          pane),
        h('aside.col', { style: { gap: 'var(--gap)', minWidth: 0 } }, nowPlaying(status), cuesCard(status), queueCard(queue))),
    );
  },
});

// ---------------------------------------------------------------- settings

// Shown in Settings > Storage & browser.
(ditto.storageCards ??= []).push(async (box) => {
  const prefs = await media('browser_prefs').catch(() => ({}));
  const wipe = h('button.btn.sm.danger-soft', { type: 'button', onClick: async () => {
    const ok = await confirmBox(t('media.sign_out_and_wipe_q'), t('media.wipe_body'), t('media.sign_out_and_wipe'));
    if (!ok) return;
    try {
      await api.browser('browser_wipe');
      webUrl = '';
      ditto.toast(t('media.wiped'));
    } catch (e) {
      fail(e);
    }
  } }, t('media.sign_out_and_wipe'));
  box.append(h('div.card.col', { style: { gap: '12px' } },
    h('h2', t('media.browser_settings')),
    h('p.muted', { style: { margin: 0, fontSize: '13px' } }, t('media.signins_kept_in', { folder: 'browser-profile-PRIVATE' })),
    h('label.row', { style: { justifyContent: 'space-between' } }, h('span', t('media.sign_out_on_start')), switchEl(!!prefs?.forget, (on) => run('set_forget', { on }), t('media.sign_out_on_start'))),
    h('div.row', wipe)));
});
