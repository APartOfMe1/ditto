// Browser-only stand-in for the Media module (UI development).
import { registerMock } from '../js/mock.js';

const programs = [
  { pid: 4100, exe: 'chrome.exe', name: 'Google Chrome', path: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', active: true, peak: 0.5 },
  { pid: 5200, exe: 'Spotify.exe', name: 'Spotify', path: null, active: true, peak: 0.35 },
  { pid: 6300, exe: 'Discord.exe', name: 'Discord', path: null, active: false, peak: 0 },
  { pid: 7400, exe: 'vlc.exe', name: 'VLC media player', path: null, active: false, peak: 0 },
];
const found = [
  { id: 'a1', url: 'https://www.youtube.com/watch?v=a1', title: 'Lofi beats to queue things to', channel: 'Chill Room', duration: 240, live: false },
  { id: 'b2', url: 'https://www.youtube.com/watch?v=b2', title: 'Airhorn sound effect (10 hours)', channel: 'Loud Things', duration: 36000, live: false },
  { id: 'c3', url: 'https://www.youtube.com/watch?v=c3', title: 'Synthwave radio', channel: 'Neon', duration: null, live: true },
  { id: 'd4', url: 'https://www.youtube.com/watch?v=d4', title: 'Victory fanfare', channel: 'SFX Library', duration: 12, live: false },
];

let tools = { state: 'missing' };
let queue = [];
let nextId = 1;
let auto = true;
let now = null; // { item, kind, title, sub, pos, dur, paused, exe }
let timer = null;
const cues = {}; // video id -> [{ id, name, start, end, mode }]
const cueList = () => ({ video: now?.video ?? null, cues: (now?.video && cues[now.video]) || [] });

const state = () => {
  if (!now) return { source: null, paused: true };
  if (now.kind === 'app') return { source: 'app', item: now.item, title: now.title, exe: now.exe, running: true, level: now.paused ? 0 : 0.2 + Math.random() * 0.4, paused: now.paused };
  return { source: 'youtube', item: now.item, video: now.video, title: now.title, sub: now.sub, pos: now.pos, dur: now.dur, paused: now.paused, loading: false, error: null, region: null };
};
const queueState = () => ({
  items: queue.map((q) => (q.kind === 'app'
    ? { id: q.id, kind: 'app', title: q.name, sub: q.exe, exe: q.exe, canLaunch: !!q.path }
    : { id: q.id, kind: 'youtube', title: q.video.title, sub: q.video.channel, duration: q.video.duration, url: q.video.url, status: 'ready' })),
  current: now?.item ?? null,
  auto,
  adding: 0,
});

registerMock('media', (cmd, args, _s, emit) => {
  const tick = () => {
    clearInterval(timer);
    timer = setInterval(() => {
      if (now && !now.paused && now.kind === 'youtube') now.pos = Math.min(now.dur ?? 0, now.pos + 0.15);
      emit('media:state', state());
    }, 150);
  };
  const play = (q) => {
    now = q.kind === 'app'
      ? { item: q.id, kind: 'app', title: q.name, exe: q.exe, paused: false }
      : { item: q.id, kind: 'youtube', video: q.video.id, title: q.video.title, sub: q.video.channel, pos: 0, dur: q.video.duration, paused: false };
    tick();
    emit('media:queue', queueState());
  };
  const add = (videos, at) => {
    const items = videos.map((video) => ({ id: nextId++, kind: 'youtube', video }));
    if (at == null) queue.push(...items); else queue.splice(at, 0, ...items);
    emit('media:queue', queueState());
    return items;
  };
  switch (cmd) {
    case 'programs':
      for (const p of programs) p.peak = p.active ? 0.15 + Math.random() * 0.5 : 0;
      return { programs: structuredClone(programs), capturing: now?.kind === 'app' ? now.exe : null };
    case 'capture': {
      const p = programs.find((x) => x.exe === args.exe);
      now = { item: null, kind: 'app', title: p?.name ?? args.exe, exe: args.exe, paused: false };
      tick();
      return state();
    }
    case 'tools': return tools;
    case 'install_tools': {
      let done = 0;
      const total = 70e6;
      tools = { state: 'installing', done, total };
      const iv = setInterval(() => {
        done = Math.min(total, done + 9e6);
        tools = done >= total ? { state: 'ready', version: '2026.12.12' } : { state: 'installing', done, total };
        emit('media:tools', tools);
        if (done >= total) clearInterval(iv);
      }, 200);
      return tools;
    }
    case 'search':
      setTimeout(() => emit('media:search', { token: args.token, results: found }), 600);
      return null;
    case 'play_video': {
      const idx = queue.findIndex((q) => q.id === now?.item);
      const [it] = add([args.video], idx + 1);
      play(it);
      return state();
    }
    case 'queue': return queueState();
    case 'add': add(args.videos, args.next ? queue.findIndex((q) => q.id === now?.item) + 1 : null); return queueState();
    case 'add_link': setTimeout(() => add([found[0]]), 500); return null;
    case 'add_app': queue.push({ id: nextId++, kind: 'app', exe: args.exe, name: args.name, path: args.path }); emit('media:queue', queueState()); return queueState();
    case 'remove': queue = queue.filter((q) => q.id !== args.id); emit('media:queue', queueState()); return queueState();
    case 'move': {
      const from = queue.findIndex((q) => q.id === args.id);
      const [it] = queue.splice(from, 1);
      queue.splice(Math.min(args.to, queue.length), 0, it);
      emit('media:queue', queueState());
      return queueState();
    }
    case 'clear': queue = queue.filter((q) => q.id === now?.item); emit('media:queue', queueState()); return queueState();
    case 'set_auto': auto = args.on; emit('media:queue', queueState()); return queueState();
    case 'launch': return null;
    case 'play': play(queue.find((q) => q.id === args.id)); return state();
    case 'pause':
      if (!now && queue.length) play(queue[0]);
      else if (now) now.paused = args.paused ?? !now.paused;
      emit('media:state', state());
      return state();
    case 'seek': if (now) now.pos = args.secs; return state();
    case 'skip': if (now) now.pos = Math.max(0, now.pos + args.secs); return state();
    case 'next': case 'prev': {
      const i = queue.findIndex((q) => q.id === now?.item) + (cmd === 'next' ? 1 : -1);
      if (queue[i]) play(queue[i]); else if (cmd === 'next') { now = null; emit('media:state', state()); emit('media:queue', queueState()); }
      return state();
    }
    case 'stop':
      now = null;
      clearInterval(timer);
      emit('media:state', state());
      emit('media:queue', queueState());
      return null;
    case 'status': return state();
    case 'cues': return cueList();
    case 'add_cue': {
      if (!now?.video) throw new Error('Play a video first.');
      const list = (cues[now.video] ??= []);
      list.push({ id: nextId++, name: `Cue ${list.length + 1}`, start: Math.round(now.pos * 10) / 10, end: null, mode: 'jump' });
      list.sort((a, b) => a.start - b.start);
      emit('media:cues', cueList());
      return null;
    }
    case 'update_cue': {
      for (const list of Object.values(cues)) {
        const c = list.find((x) => x.id === args.id);
        if (c) Object.assign(c, args.patch);
      }
      emit('media:cues', cueList());
      return cueList();
    }
    case 'delete_cue': {
      for (const k of Object.keys(cues)) cues[k] = cues[k].filter((x) => x.id !== args.id);
      emit('media:cues', cueList());
      return cueList();
    }
    case 'fire_cue': {
      for (const list of Object.values(cues)) {
        const c = list.find((x) => x.id === args.id);
        if (c && now) { now.pos = c.start; now.paused = false; }
      }
      return state();
    }
    default: return null;
  }
});
