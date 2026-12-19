// Backend bridge. In the app it talks to Rust through Tauri; opened in a
// plain browser (UI development) it falls back to a small in-memory mock.

const tauri = window.__TAURI__;
const listeners = new Map();

export const isMock = !tauri;

export async function call(method, args = {}) {
  if (tauri) return tauri.core.invoke('call', { method, args });
  const { mockCall } = await import('./mock.js');
  return mockCall(method, args, emitLocal);
}

/** Native file dialog: pick({ save, name, filter: [label, [exts]], folder }). */
export async function pick({ save = false, name = null, filter = null, folder = false } = {}) {
  if (!tauri) return window.prompt('Path (browser preview)') || null;
  return tauri.core.invoke('pick_path', { save, name, filterName: filter?.[0] ?? null, filterExt: filter?.[1] ?? null, folder });
}

/** The Media page's browser panel and other native bits (no-ops in the mock). */
export async function browser(cmd, args = {}) {
  if (tauri) return tauri.core.invoke(cmd, args);
  if (cmd === 'open_external') return { exe: 'chrome.exe', path: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe' };
  if (cmd === 'browser_go') return args.url.includes('://') ? args.url : `https://${args.url}`;
  return null;
}

/** Module command shortcut: module('library', 'search', {q}) */
export function module(id, cmd, args = {}) {
  return call('module', { module: id, cmd, args });
}

export function on(event, cb) {
  if (!listeners.has(event)) {
    listeners.set(event, new Set());
    if (tauri) tauri.event.listen(event, (e) => emitLocal(event, e.payload));
  }
  listeners.get(event).add(cb);
  return () => listeners.get(event).delete(cb);
}

function emitLocal(event, payload) {
  for (const cb of listeners.get(event) ?? []) {
    try {
      cb(payload);
    } catch (e) {
      console.error(e);
    }
  }
}
