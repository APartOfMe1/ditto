// In-browser stand-in for the Rust backend, for UI work only.
let state;
const mockModules = {};

export function registerMock(module, handler) {
  mockModules[module] = handler;
}

async function load() {
  if (!state) {
    await import('../dev/library-mock.js');
    await import('../dev/media-mock.js');
    state = await (await fetch('dev/state.json')).json();
    if (!state.buses.length) {
      state.buses = [
        { id: 'voice', name: 'Voice', gain_db: 0, mute: false, to_mic: true, to_ear: false },
        { id: 'library', name: 'Library', gain_db: -3, mute: false, to_mic: true, to_ear: true },
        { id: 'vocoder', name: 'Vocoder', gain_db: -6, mute: false, to_mic: true, to_ear: true },
        { id: 'timewarp', name: 'Time-Warp', gain_db: 0, mute: false, to_mic: true, to_ear: false },
        { id: 'vocoder.music', name: 'Song', gain_db: -3, mute: false, to_mic: false, to_ear: true },
        { id: 'media', name: 'App audio', gain_db: 0, mute: false, to_mic: true, to_ear: false },
        { id: 'media_yt', name: 'YouTube', gain_db: -6, mute: false, to_mic: true, to_ear: true },
        { id: 'preview', name: 'Previews (only you)', gain_db: 0, mute: false, to_mic: false, to_ear: true },
      ];
    }
    state.engine = { running: true, input: 'Microphone (HyperX SoloCast 2)', send: 'CABLE Input (VB-Audio Virtual Cable)', monitor: 'Headphones (AirPods Pro)', sample_rate: 48000, warnings: [] };
  }
  return state;
}


export async function mockCall(method, args, emit) {
  const s = await load();
  switch (method) {
    case 'get_state': return structuredClone(s);
    case 'set_tour_done': s.settings.tour_done = args.done; return null;
    case 'open_url': window.open(args.url, '_blank'); return null;
    case 'bind': {
      const list = s.settings.hotkeys;
      for (let i = list.length - 1; i >= 0; i--) if (list[i].action === args.action || (args.chord && list[i].chord === args.chord)) list.splice(i, 1);
      if (args.chord) list.push({ action: args.action, chord: args.chord });
      return null;
    }
    case 'get_meters': return { input: 0.1, mic: 0.1, ear: 0.1, buses: {}, latency_ms: { mic: 47.5 }, underruns: 0, cpu_percent: 1.8 };
    case 'list_devices': return { inputs: [{ name: 'Microphone (HyperX SoloCast 2)', default: false }, { name: 'CABLE Output (VB-Audio Virtual Cable)', default: true }], outputs: [{ name: 'CABLE Input (VB-Audio Virtual Cable)', default: false }, { name: 'Headphones (AirPods Pro)', default: true }] };
    case 'set_audio': s.settings.audio = { ...s.settings.audio, ...args.audio }; return { ok: true, error: null };
    case 'set_theme': s.settings.appearance.theme = args.name; return null;
    case 'list_themes': return ['studio', 'midnight', 'dusk', 'oled', 'phosphor', 'paper'];
    case 'about': return { version: '0.1.0', data_dir: s.data_dir ?? 'C:\\Ditto\\data', backend: s.settings.audio.low_latency ? { low_latency: true, period_ms: s.settings.audio.exclusive_mic ? 3 : 10, exclusive_mic: !!s.settings.audio.exclusive_mic, fallback: null } : { low_latency: false, period_ms: null, exclusive_mic: false, fallback: null } };
    case 'theme_css': {
      // Serve the repo root (see .claude/launch.json) so built-in themes load from crates/host/themes.
      if (args.name === 'studio') return '';
      const r = await fetch(`/crates/host/themes/${args.name}.css`);
      return r.ok ? r.text() : '';
    }
    case 'storage_usage': return [['library', 1.2e9], ['models', 1.9e9], ['songs', 8.4e8], ['presets', 2e4]];
    case 'set_bypass': s.bypass = args.on; setTimeout(() => emit('state:updated'), 0); return null;
    case 'move_effect': { const i = s.chain.findIndex((x) => x.uid === args.uid); if (i >= 0) { const [it] = s.chain.splice(i, 1); s.chain.splice(args.index, 0, it); } return null; }
    case 'set_silenced': s.silenced = args.on; setTimeout(() => emit('state:updated'), 0); return null;
    case 'select_preset': s.active_preset = args.id; return { missing: [] };
    case 'set_param': {
      for (const slot of s.chain) if (slot.uid === args.uid) for (const p of slot.params) if (p.id === args.param) p.value = args.value;
      s.dirty = true;
      return args.value;
    }
    case 'set_ducking': s.settings.ducking = { enabled: false, depth_db: 10, attack_ms: 15, release_ms: 400, ...s.settings.ducking, ...args }; return s.settings.ducking;
    case 'set_bus': Object.assign(s.buses.find((b) => b.id === args.id), args.state); setTimeout(() => emit('state:updated'), 0); return null;
    case 'module': return mockModules[args.module]?.(args.cmd, args.args, s, emit) ?? null;
    case 'ext_list': return mockExt;
    case 'midi_status': return { connected: s.settings.controls?.midi_input ? 'nanoKONTROL2' : null, error: null, inputs: ['nanoKONTROL2', 'Launchpad Mini'] };
    case 'set_controls': s.settings.controls = args.controls; return { connected: null, error: null, inputs: ['nanoKONTROL2', 'Launchpad Mini'] };
    case 'remote_info': return { url: 'http://192.168.1.20:17425/?token=4f1c9a2b7e3d8f60a1b2c3d4e5f60718', base: 'http://192.168.1.20:17425', token: '4f1c9a2b7e3d8f60a1b2c3d4e5f60718' };
    case 'midi_learn': setTimeout(() => emit('midi:captured', { msg: 'cc:7', ch: 1 }), 600); return null;
    case 'builder_save': { const d = { ...args.def, id: args.def.id || `user.${args.def.name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}` }; mockExt.builder = mockExt.builder.filter((x) => x.id !== d.id).concat(d); return d.id; }
    case 'ext_call': return null;
    case 'update_status': return { state: 'up_to_date', current: '1.1.0', version: null, notes: [], page: null, done: 0, total: 0, error: null, skipped: false, installed: false };
    case 'update_check': setTimeout(() => emit('update:status', { state: 'up_to_date', current: '1.1.0', notes: [] }), 400); return null;
    case 'set_check_updates': s.settings.check_updates = args.on; return null;
    case 'whats_new': return [];
    case 'changelog': return [
      { version: '1.1.0', date: '2026-12-20', groups: [{ title: 'New', items: ['**Media page:** play YouTube, any web page or any running app through Ditto.', '**Installer** with Start menu and desktop shortcuts.'] }] },
      { version: '1.0.0', date: '2026-12-19', groups: [{ title: 'New', items: ['First release.'] }] },
    ];
    default: return null;
  }
}

const perm = (id, text) => ({ id, text });
const mockExt = {
  folder: 'D:\\Ditto\\extensions',
  errors: [],
  permissions: [],
  builder: [
    { id: 'user.cave-demon', name: 'Cave Demon', category: 'My effects', description: 'Pitch down, echo and a huge cave.', author: '', version: 1,
      blocks: [{ effect: 'core.pitch', params: { semitones: -7, mix: 1 }, wet: 1, enabled: true }, { effect: 'core.echo', params: {}, wet: 0.6, enabled: true }, { effect: 'core.reverb', params: {}, wet: 1, enabled: true }],
      knobs: [{ block: 0, param: 'semitones', name: 'Depth' }], mods: [{ kind: 'lfo', rate: 0.3, block: 0, param: 'semitones', depth: 0.5 }] },
  ],
  extensions: [
    { manifest: { id: 'squelch', name: 'Squelch', version: '0.3.0', author: 'Sam', kind: 'effect', description: 'Radio click and hiss when you start and stop talking.', permissions: [] }, folder: 'squelch', approved: true, enabled: true, active: true, error: null, new_permissions: [], tripped: false, permission_text: [] },
    { manifest: { id: 'voice-roulette', name: 'Voice Roulette', version: '0.2.0', author: 'you', kind: 'module', description: 'Switches to a random preset every sentence.', permissions: ['voice'], module: { title: 'Roulette', actions: [] } }, folder: 'voice-roulette', approved: true, enabled: true, active: true, error: null, new_permissions: [], tripped: false, permission_text: [perm('voice', 'Switch presets, bypass and mute your voice')] },
    { manifest: { id: 'game-mute-sync', name: 'Game Mute Sync', version: '0.1.0', author: 'Alex', kind: 'module', description: 'Mirrors your Discord mute state onto Ditto.', permissions: ['voice', 'network'] }, folder: 'game-mute-sync', approved: false, enabled: true, active: false, error: null, new_permissions: [], tripped: false, permission_text: [perm('voice', 'Switch presets, bypass and mute your voice'), perm('network', 'Connect to the internet')] },
    { manifest: { id: 'midnight-tape', name: 'Midnight Tape', version: '1.1.0', author: 'Jules', kind: 'theme', description: 'Deep blue with cassette-label type.', permissions: [] }, folder: 'midnight-tape', approved: true, enabled: true, active: true, error: null, new_permissions: [], tripped: false, permission_text: [] },
  ],
};
