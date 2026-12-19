// Browser-only stand-in for the Library module (UI development).
import { registerMock } from '../js/mock.js';

const titles = ['yes', 'no', 'hello', 'nice shot', 'behind you', 'going to', 'not', 'what', 'absolutely not', 'good game', 'thank you', "let's go", 'one more game', 'I', 'am', 'do', 'that'];
// One take with a trim, for the trim editor.
const mockTake = { trim: [330, 1080], auto_trim: [330, 1080], file_ms: 1400 };
const clips = titles.map((t, i) => ({ id: `c${i}`, title: t, needs_title: false, text: '', kind: t.includes(' ') ? 'phrase' : 'word', tags: i % 3 ? [] : ['reaction'], delivery: null, trigger: null, pad: i < 3 ? i + 1 : null, gain_db: 0, through_fx: false, favorite: i === 2, takes: 1 + (i % 3), best: 0, ms: 300 + i * 40, peaks: Array.from({ length: 48 }, (_, k) => Math.round(255 * Math.sin((Math.PI * (k + 0.5)) / 48) * (0.4 + 0.6 * Math.abs(Math.sin(k * 1.7 + i))))), plays: i, created: 1000 - i, playing: false }));
const norm = (s) => s.toLowerCase().replace(/[^a-z0-9' ]/g, ' ').replace(/\s+/g, ' ').trim();

const cols = [{ id: 'soundboard', name: 'Soundboard', clips: ['c0', 'c1', 'c2'], pads: { 1: 'c0', 2: 'c1', 3: 'c2' }, colors: { c0: 'teal', c2: 'orange' }, page_names: { 0: 'Reactions' } }];
const colView = (k) => ({ id: k.id, name: k.name, count: k.clips.length, pads: Object.keys(k.pads).length, page_names: k.page_names ?? {} });
const withCols = (c) => ({ ...c, collections: cols.filter((k) => k.clips.includes(c.id)).map((k) => k.id) });
let playingMock = [];
let mockTick = 0;

registerMock('library', (cmd, args, _s, emit) => {
  switch (cmd) {
    case 'collections': return cols.map(colView);
    case 'collection_create': { const k = { id: args.name.toLowerCase().replace(/\W+/g, '-'), name: args.name, clips: [], pads: {}, colors: {}, page_names: {} }; cols.push(k); emit?.('library:changed'); return colView(k); }
    case 'collection_add': { const k = cols.find((x) => x.id === args.id); for (const c of args.clips) if (!k.clips.includes(c)) k.clips.push(c); return null; }
    case 'collection_remove': { const k = cols.find((x) => x.id === args.id); k.clips = k.clips.filter((c) => c !== args.clip); for (const p in k.pads) if (k.pads[p] === args.clip) delete k.pads[p]; return null; }
    case 'collection_rename': cols.find((x) => x.id === args.id).name = args.name; return null;
    case 'collection_delete': cols.splice(cols.findIndex((x) => x.id === args.id), 1); return null;
    case 'set_pad': { const k = cols.find((x) => x.id === args.id); for (const p in k.pads) if (k.pads[p] === args.clip) delete k.pads[p]; if (args.clip) { k.pads[args.pad] = args.clip; if (!k.clips.includes(args.clip)) k.clips.push(args.clip); } else delete k.pads[args.pad]; return null; }
    case 'pads': { const k = cols.find((x) => x.id === args.id); return Object.entries(k.pads).map(([p, id]) => ({ ...withCols(clips.find((c) => c.id === id)), pad: Number(p), color: k.colors?.[id] ?? null })); }
    case 'set_pad_color': { const k = cols.find((x) => x.id === args.id); k.colors ??= {}; if (args.color) k.colors[args.clip] = args.color; else delete k.colors[args.clip]; return null; }
    case 'set_page_name': { const k = cols.find((x) => x.id === args.id); k.page_names ??= {}; if (args.name?.trim()) k.page_names[args.page] = args.name.trim(); else delete k.page_names[args.page]; return null; }
    case 'play': case 'preview': {
      // Several at once, like the real player; each lasts 6 s here.
      const c = clips.find((x) => x.id === args.id);
      const voice = (playingMock.at(-1)?.voice ?? 0) + 1;
      playingMock.push({ voice, clip: c.id, title: c.title, preview: cmd === 'preview', pos: 0, len: 6 });
      if (!mockTick) mockTick = setInterval(() => {
        for (const p of playingMock) p.pos += 0.15;
        playingMock = playingMock.filter((p) => p.pos < p.len);
        emit?.('library:playing', playingMock.map((p) => p.clip));
        if (!playingMock.length) { clearInterval(mockTick); mockTick = 0; return; }
        emit?.('library:now_playing', playingMock);
      }, 150);
      emit?.('library:playing', playingMock.map((p) => p.clip));
      return voice;
    }
    case 'seek': { const p = playingMock.find((x) => x.voice === args.voice); if (p) p.pos = args.secs; return null; }
    case 'stop': playingMock = args.voice ? playingMock.filter((p) => p.voice !== args.voice) : []; emit?.('library:playing', playingMock.map((p) => p.clip)); return null;
    case 'now_playing': return playingMock;
    case 'facets': return { total: clips.length, takes: 30, ms: 9000, filters: { all: clips.length, word: 9, phrase: 8, sound: 0, untitled: 0, favorites: 1, pads: 3 }, tags: [['reaction', 6]], deliveries: [] };
    case 'list': {
      const q = norm(args.query ?? '');
      let items = clips.filter((c) => !q || q.split(' ').every((w) => norm(c.title).split(' ').some((t) => t.startsWith(w.slice(0, 2)))));
      if (args.filter?.startsWith('col:')) { const k = cols.find((x) => `col:${x.id}` === args.filter); items = items.filter((c) => k?.clips.includes(c.id)); }
      items = items.map(withCols);
      return { total: items.length, items: items.slice(0, args.limit ?? 200) };
    }
    case 'settings': return { gap_ms: 40, crossfade_ms: 12, record_processed: false, preroll_ms: 250, auto_trim: true, normalize: true, target_db: -20, merge_takes: true, take_mode: 'best', clip_that_secs: 10, ask_title: true, transcribe: true, whisper_model: 'base.en' };
    case 'speech_status': return { transcribe: true, selected: 'base.en', models: [{ name: 'tiny.en', size_mb: 75, note: 'Fastest, fine for clear single words', installed: false }, { name: 'base.en', size_mb: 142, note: 'Recommended: accurate and still light', installed: false }, { name: 'small.en', size_mb: 466, note: 'Most accurate, slower and heavier', installed: false }], downloading: null, pending: 0, untitled: 2 };
    case 'sentence': {
      const words = norm(args.text).split(' ');
      const pieces = words.map((w) => ({ text: w, clip: clips.find((c) => norm(c.title) === w) ?? null }));
      return { pieces, missing: pieces.filter((p) => !p.clip).map((p) => p.text) };
    }
    case 'get': return { ...clips.find((c) => c.id === args.id), take_list: [{ file: 'x', ms: mockTake.trim ? mockTake.trim[1] - mockTake.trim[0] : 1400, peaks: clips[0].peaks, ...mockTake }] };
    case 'take_wave': return { peaks: Array.from({ length: args.bars ?? 240 }, (_, k) => { const x = k / (args.bars ?? 240); return x < 0.25 || x > 0.75 ? 8 : Math.round(255 * Math.abs(Math.sin(k * 0.37)) * Math.sin(Math.PI * (x - 0.25) * 2)); }), file_ms: 1400, trim: mockTake.trim, auto_trim: [330, 1080] };
    case 'set_trim': { mockTake.trim = args.reset ? [330, 1080] : (args.start_ms > 0 || args.end_ms < 1400 ? [args.start_ms, args.end_ms] : null); return clips.find((c) => c.id === args.id); }
    default: return null;
  }
});

let warp = { replay_secs: 30, slots: [
  { id: 'ff', name: 'Fast-forward', speed: 2, pitch: 'keep', semitones: 0, reverse: false, trim: true, with_fx: false, talk: 'mute', max_secs: 60 },
  { id: 'slow', name: 'Slow-mo', speed: 0.5, pitch: 'tape', semitones: 0, reverse: false, trim: true, with_fx: false, talk: 'mute', max_secs: 60 },
  { id: 'chip', name: 'Chipmunk rant', speed: 1.6, pitch: 'tape', semitones: 0, reverse: false, trim: true, with_fx: false, talk: 'mute', max_secs: 60 },
  { id: 'rev', name: 'Backwards', speed: 1, pitch: 'keep', semitones: 0, reverse: true, trim: true, with_fx: false, talk: 'mute', max_secs: 60 },
] };
registerMock('timewarp', (cmd, args) => {
  if (cmd === 'settings') return warp;
  if (cmd === 'save_slot') {
    const s = { ...args.slot, id: args.slot.id || `s${Date.now()}` };
    const i = warp.slots.findIndex((x) => x.id === s.id);
    if (i >= 0) warp.slots[i] = { ...warp.slots[i], ...s }; else warp.slots.push({ speed: 1.5, pitch: 'keep', semitones: 0, reverse: false, trim: true, with_fx: false, talk: 'mute', max_secs: 60, ...s });
    return s;
  }
  return null;
});

const songs = [
  { id: 'tetris', title: 'Korobeiniki (Tetris theme)', secs: 82, has_audio: true, has_midi: true, midi_track: 1, melody_source: 'midi', melody_notes: 64, stereo: true, loaded: true, loading: false },
  { id: 'ode', title: 'Ode to Joy', secs: 125, has_audio: false, has_midi: true, midi_track: 0, melody_source: 'midi', melody_notes: 60, stereo: false, loaded: false, loading: false },
  { id: 'loop', title: 'synthwave loop', secs: 48, has_audio: true, has_midi: false, midi_track: null, melody_source: '', melody_notes: 0, stereo: true, loaded: false, loading: false },
];
const mel = [[76,1],[71,.5],[72,.5],[74,1],[72,.5],[71,.5],[69,1],[69,.5],[72,.5],[76,1],[74,.5],[72,.5],[71,1.5],[72,.5],[74,1],[76,1],[72,1],[69,1],[69,2]];
let t = 0;
const melody = mel.map(([key, d]) => { const n = { start: t * 0.4, end: (t + d) * 0.4 - 0.02, key, vel: 100 }; t += d; return n; });
let vcfg = { mode: 'synth', carrier: 'mix', backing: 'song', bands: 24, attack_ms: 4, release_ms: 60, formant: 0, sibilance: 0.3, wet: 1, dry: 0, music: 0.6, strength: 0.85, replace_voice: true, gate: true, speed: 1, last_song: 'tetris' };
registerMock('vocoder', (cmd, args) => {
  switch (cmd) {
    case 'list': return songs;
    case 'settings': return vcfg;
    case 'set_settings': vcfg = { ...vcfg, ...args }; return vcfg;
    case 'melody': return melody;
    case 'status': return { song: 'tetris', playing: true, pos: 2.1, secs: 82, bands: Array.from({ length: 24 }, (_, i) => 0.02 * Math.abs(Math.sin(i * 0.7)) + 0.001), pitch: 330, target: 76, loop: [1.0, 6.5] };
    default: return null;
  }
});
