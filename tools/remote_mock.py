"""Serves the phone remote page with made-up data, for checking its layout
in a browser without starting Ditto. Run: python tools/remote_mock.py"""
import json, re, time, html
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse, parse_qs

UI = Path(__file__).resolve().parent.parent / "apps" / "ditto" / "ui"
STRINGS = json.loads((UI / "strings" / "en.json").read_text(encoding="utf-8"))

def text(key):
    group, name = key.split(".", 1)
    v = STRINGS.get(group, {}).get(name, key)
    return v["other"] if isinstance(v, dict) else v

def page():
    src = (UI / "remote.html").read_text(encoding="utf-8")
    def fill(m):
        tag = m.group(1)
        return json.dumps(text(tag[5:])) if tag.startswith("json:") else html.escape(text(tag))
    return re.sub(r"\{\{([a-z0-9_.:]+)\}\}", fill, src)

CLIPS = [dict(id=f"c{i}", title=t, kind=k) for i, (t, k) in enumerate([
    ("BuBuBoo Cry For Me (sus version)", "sound"), ("nice shot", "phrase"), ("airhorn", "sound"), ("let's go", "phrase"),
    ("absolutely not", "phrase"), ("gg", "word"), ("hello", "word"), ("what", "word"), ("one sec", "phrase"), ("ok", "word"),
    ("I'll be right back, my cat is on the keyboard again", "phrase"), ("bruh", "word")])]
S = {
    "status": {"silenced": False, "muted": False, "bypass": False},
    "presets": [dict(id=i, name=n, category=c, favorite=False) for i, n, c in [
        ("clean", "Clean", "Basics"), ("radio", "Radio Pilot", "Character"), ("deep", "Deep", "Pitch"), ("chip", "Chipmunk", "Pitch"),
        ("demon", "Demon", "Character"), ("robot", "Robot", "Character"), ("mega", "Megaphone", "Basics"), ("cave", "Cave Demon", None)]],
    "active_preset": "radio",
    "collections": [{"id": "stream", "name": "Stream", "count": 8, "pads": 6}, {"id": "callouts", "name": "Callouts", "count": 3, "pads": 0}],
    "playing": [],
    "timewarp": {"slots": [{"id": "ff", "name": "Fast-forward"}, {"id": "slow", "name": "Slow-mo"}, {"id": "chip", "name": "Chipmunk rant"}, {"id": "back", "name": "Backwards"}], "replay_secs": 30, "stoppable": False},
    "vocoder": {"songs": [{"id": "tetris", "title": "Tetris theme", "secs": 161}, {"id": "lofi", "title": "Lo-fi loop", "secs": 94}], "song": "tetris", "playing": False, "pos": 0, "secs": 161},
}
voices = {}  # voice id -> (clip, started)

def playing():
    now = time.time(); out = []
    for v, (c, t0) in list(voices.items()):
        ln = 4.0 if c["kind"] != "sound" else 12.0
        if now - t0 > ln: del voices[v]; continue
        out.append({"voice": v, "clip": c["id"], "title": c["title"], "pos": now - t0, "len": ln, "preview": False})
    return out

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send(self, code, body, ctype="application/json"):
        b = body if isinstance(body, bytes) else (json.dumps(body) if ctype == "application/json" else body).encode()
        self.send_response(code); self.send_header("Content-Type", ctype); self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_POST(self): self.do_GET()
    def do_GET(self):
        u = urlparse(self.path); q = {k: v[0] for k, v in parse_qs(u.query).items()}; p = u.path
        if p == "/": return self.send(200, page(), "text/html; charset=utf-8")
        if p.startswith("/fonts/"):
            f = UI / "fonts" / Path(p).name
            return self.send(200, f.read_bytes(), "font/woff2") if f.exists() else self.send(404, {})
        if p == "/api/remote":
            if S["vocoder"]["playing"]: S["vocoder"]["pos"] = min(S["vocoder"]["secs"], S["vocoder"]["pos"] + 0.5)
            return self.send(200, {**S, "playing": playing()})
        if p == "/api/sounds":
            f = q.get("filter", "all"); text_q = q.get("q", "").lower()
            items = CLIPS if f == "all" else CLIPS[:8] if f == "col:stream" else CLIPS[8:11] if f == "col:callouts" else []
            items = [c for c in items if text_q in c["title"].lower()]
            pads = [dict(c, pad=i) for i, c in enumerate(CLIPS[:6])] if f == "col:stream" else []
            return self.send(200, {"items": items, "total": len(items), "pads": pads})
        if p.startswith("/api/action/"):
            a = p.rsplit("/", 1)[1]
            if a == "app.mute_all": S["status"]["silenced"] ^= True
            elif a == "voice.mute": S["status"]["muted"] ^= True
            elif a == "voice.bypass": S["status"]["bypass"] ^= True
            elif a.startswith("preset."): S["active_preset"] = a[7:]
            return self.send(200, {"ok": True})
        if p.startswith("/api/do/"):
            c = p.rsplit("/", 1)[1]
            if c == "library.play":
                clip = next(x for x in CLIPS if x["id"] == q["id"]); voices[len(voices) + int(time.time() * 1000) % 100000] = (clip, time.time())
            elif c == "library.stop":
                if "voice" in q: voices.pop(int(float(q["voice"])), None)
                else: voices.clear()
            elif c == "library.seek":
                v = int(float(q["voice"]))
                if v in voices: voices[v] = (voices[v][0], time.time() - float(q["secs"]))
            elif c == "vocoder.toggle": S["vocoder"]["playing"] ^= True
            elif c == "vocoder.select": S["vocoder"].update(song=q["id"], pos=0)
            elif c == "vocoder.seek": S["vocoder"]["pos"] = float(q["secs"])
            return self.send(200, {"ok": True})
        self.send(404, {"error": "not found"})

if __name__ == "__main__":
    print("Remote mock on http://127.0.0.1:5175/?token=x")
    ThreadingHTTPServer(("127.0.0.1", 5175), H).serve_forever()
