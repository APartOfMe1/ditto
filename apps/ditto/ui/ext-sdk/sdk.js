// Ditto extension SDK (served at /_ditto/sdk.js inside module frames).
// ditto.call(method, args) -> Promise, ditto.on(event, fn), ditto.toast(text),
// ditto.storage.get(key) / ditto.storage.set(key, value).
(() => {
  let seq = 0;
  const pending = new Map();
  const handlers = new Map();
  window.addEventListener('message', (e) => {
    if (e.source !== window.parent) return;
    const m = e.data;
    if (!m || m.ditto !== 1) return;
    if (m.reply != null) {
      const p = pending.get(m.reply);
      if (!p) return;
      pending.delete(m.reply);
      if (m.error) p.reject(new Error(m.error));
      else p.resolve(m.result);
    } else if (m.event) {
      for (const fn of handlers.get(m.event) ?? []) {
        try {
          fn(m.payload);
        } catch (err) {
          console.error(err);
        }
      }
    }
  });
  const ditto = {
    call(method, args = {}) {
      const id = ++seq;
      return new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject });
        window.parent.postMessage({ ditto: 1, id, method, args }, '*');
      });
    },
    on(event, fn) {
      if (!handlers.has(event)) handlers.set(event, new Set());
      handlers.get(event).add(fn);
      return () => handlers.get(event).delete(fn);
    },
    toast(message) {
      return ditto.call('toast', { message: String(message) });
    },
    storage: {
      get: (key) => ditto.call('storage.get', key == null ? {} : { key }),
      set: (key, value) => ditto.call('storage.set', { key, value }),
    },
  };
  // The app sends its theme colours so modules match the current theme.
  ditto.on('theme', (vars) => {
    for (const [k, v] of Object.entries(vars)) document.documentElement.style.setProperty(k, v);
  });
  window.ditto = ditto;
  window.parent.postMessage({ ditto: 1, ready: true }, '*');
})();
