// Runs in every page of the Media browser (top frame only). Reports what the
// page is playing to Ditto through WebView2's message channel (not Tauri's
// IPC) and lets Ditto play, pause and seek it. Nothing else crosses over.
(() => {
  if (window.top !== window) return;
  const post = (o) => {
    try { window.chrome.webview.postMessage('ditto-media:' + JSON.stringify(o)); } catch (_) { /* no channel */ }
  };
  const pick = () => {
    const els = [...document.querySelectorAll('video, audio')];
    return els.find((e) => !e.paused) || els.sort((a, b) => (b.duration || 0) - (a.duration || 0))[0] || null;
  };
  let last = '';
  const report = (force) => {
    const m = pick();
    const o = m
      ? { k: 'media', has: true, pos: m.currentTime, dur: Number.isFinite(m.duration) ? m.duration : null, paused: m.paused, ended: m.ended, title: document.title, url: location.href }
      : { k: 'media', has: false, title: document.title, url: location.href };
    const key = JSON.stringify([o.has, o.paused, o.ended, Math.floor(o.pos || 0), o.dur, o.title, o.url]);
    if (force === true || key !== last) {
      last = key;
      post(o);
    }
  };
  setInterval(report, 500);
  for (const ev of ['play', 'pause', 'ended', 'seeked', 'loadedmetadata']) document.addEventListener(ev, () => report(true), true);
  // Signs the site won't work here (Ditto then offers your own browser).
  document.addEventListener('error', (e) => {
    const t = e.target;
    if (t && (t.tagName === 'VIDEO' || t.tagName === 'AUDIO') && t.error && t.error.code === 4) post({ k: 'blocked', reason: 'media', url: location.href });
  }, true);
  if (navigator.requestMediaKeySystemAccess) {
    const orig = navigator.requestMediaKeySystemAccess.bind(navigator);
    navigator.requestMediaKeySystemAccess = (...a) => orig(...a).catch((err) => {
      post({ k: 'blocked', reason: 'drm', url: location.href });
      throw err;
    });
  }
  window.addEventListener('load', () => setTimeout(() => {
    const text = ((document.body && document.body.innerText) || '').slice(0, 20000).toLowerCase();
    if (/browser (is|isn't|is not) supported|unsupported browser|switch to a supported browser|update your browser to/.test(text)) post({ k: 'blocked', reason: 'unsupported', url: location.href });
  }, 1500));
  Object.defineProperty(window, '__dittoMedia', {
    value: Object.freeze({
      play() { const m = pick(); if (m) m.play(); },
      pause() { const m = pick(); if (m) m.pause(); },
      seek(t) { const m = pick(); if (m) m.currentTime = Math.max(0, t); },
    }),
  });
})();
