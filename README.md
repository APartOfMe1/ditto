# Ditto

A real-time voice changer for Windows, built to run next to games. Your mic goes through an effect chain and out to VB-Audio Virtual Cable, so Discord and games hear the changed voice. On top of that sit a voice library and soundboard, a song vocoder, Time-Warp replays and an extension system.

## Setup

1. Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free).
2. Build:
   ```powershell
   cargo build --release -p ditto
   ```
   Needs Rust 1.84+ and the Visual Studio C++ build tools (for whisper.cpp; their bundled CMake is found automatically).
3. Run `target\release\ditto.exe`. In Discord, set **Input Device** to **CABLE Output (VB-Audio Virtual Cable)**.

### Your data

Ditto keeps everything in one data folder: settings, presets, clips, songs, models, extensions and themes. By default that's `%LOCALAPPDATA%\Ditto`, so the exe can live anywhere (Downloads, Program Files, a games folder) and needs no installer or admin rights. **Settings › Storage** shows the folder and can move it (it copies everything, then switches). The UI fonts are bundled, so it works offline.

**Portable mode:** if a `data` folder or a `portable.json` is next to `ditto.exe`, Ditto keeps its data there instead (`portable.json` can point anywhere, e.g. `{ "data_dir": "D:\\DittoData" }`). Use this to run from a USB drive; copy the exe and the folder to move to another PC (VB-Cable still needs installing there).

### Sharing it

`ditto.exe` is the whole app: the UI, fonts, themes and whisper.cpp are built in and the C runtime is linked statically, so nothing else ships beside it. The other PC needs the WebView2 runtime (built into Windows 11 and current Windows 10) and VB-Cable to be heard in Discord or games. Speech models download from Settings when wanted. The exe is unsigned, so SmartScreen asks once (More info › Run anyway). Tagged releases on GitHub attach it as `ditto-<tag>-windows-x64.exe`.

## What's in it

| Page | What it does |
|---|---|
| **Voice** | The effect chain and presets. 24 effects: pitch, filters, EQ, drive, echo, reverb, robot, crusher, noise gate, RNNoise noise suppression, compressor, limiter, chorus, flanger, phaser, tremolo, harmonizer, whisper, stutter, freeze, auto-wah, shout drive, radio, gain. Plus a mixer where every source can go to your mic, your ears, or both. |
| **Library** | Record clips with a hotkey (pre-roll keeps first syllables), auto-trim, normalize, multiple takes. Local speech recognition names recordings for you. Typo-tolerant search, a quick-search popup over games (Ctrl+Space), a sentence builder that strings clips together, **collections** (each its own soundboard of pads; drag clips onto pads or collections), a now-playing bar with seek and stop, and **trigger phrases**: say a phrase and its clip plays. |
| **Time-Warp** | Hold a key: your mic goes quiet and Ditto records. Let go: it replays what you said faster, slower, pitched like tape, or reversed. Also "replay the last N seconds". |
| **Vocoder** | Import a song (MP3/WAV/OGG/FLAC) and/or MIDI. Three modes: classic vocoder, synth carrier playing the melody, or melody follow (auto-tune onto the song's notes). Instrumentals work: the melody comes from the MIDI file or is detected from the lead instrument. Loop A–B, speed, band meters, melody lane. |
| **Extensions** | Effect Builder (no code), code effects (WebAssembly), modules (HTML/JS pages with hotkey actions), themes (CSS), `.vxpack` sharing. See [docs/EXTENSIONS.md](docs/EXTENSIONS.md). |
| **Settings** | Devices, hotkeys, speech models, **MIDI controllers** (learn mode; pads run actions, knobs move volumes or effect settings), **Stream Deck & phone remote** (token-protected local web API; the phone page has Voice, Sounds, Time-Warp and Vocoder tabs; `python tools/remote_mock.py` previews it with sample data), storage, themes (Studio, Midnight, Dusk, OLED, Phosphor, Paper, or your own CSS), startup, About (version, data folder, latency, dropouts), and the guided tour (quick or full; opens on first launch). |

## The app's text

All of Ditto's text (buttons, messages, effect names, hotkey names, the phone remote) lives in one file: [`apps/ditto/ui/strings/en.json`](apps/ditto/ui/strings/en.json). It's grouped by page, and each line is a named key and its text:

```json
"library": {
  "record": "Record",
  "saved_title": "Saved “{title}”",
  "count_clips": { "one": "{count} clip", "other": "{count} clips" }
}
```

- Change the text on the right, then rebuild. Don't rename the keys on the left: they're what the code asks for.
- `{title}`, `{count}` and so on are filled in by the app. Entries with `one` and `other` are picked by the number.
- A few lines allow `<b>bold</b>`.
- The `effects` group names the built-in effects and their settings.

In code, the UI uses `t('library.saved_title', { title })` (from `js/i18n.js`) and Rust uses `tr!("library.saved_title", title = name)` (from the `ditto-strings` crate). `cargo test -p ditto-strings` checks that every key the code uses exists, that each one gets the right `{values}`, and that nothing in the file is unused. A translation would be another file in the same shape.

## Speech recognition

**Settings › Library & speech** downloads a whisper.cpp model (base.en, 142 MB, recommended) into `data\models\whisper`. It runs on the CPU with 1–4 threads, loads only while working and unloads after 90 s idle. Nothing leaves your PC. Trigger phrases are off by default; when on, Ditto only transcribes while you're talking, one utterance at a time, so it can't build a backlog while you game.

## Developing

```
crates/engine     audio I/O (cpal, plus a low-latency WASAPI backend), graph, buses, ducking, lock-free params, stats
crates/effects    built-in effects
crates/host       settings, presets, hotkeys, MIDI, modules, extensions, Effect Builder, WASM sandbox
crates/modules    Library, Time-Warp, Vocoder, speech worker
crates/whisper    whisper.cpp (vendored in third_party/) behind a tiny C shim
apps/ditto        the Tauri app: API, remote server, extension protocol, UI in apps/ditto/ui
```

- **UI work without Rust:** `python -m http.server 5174` from the repo root and open http://localhost:5174/apps/ditto/ui/; it runs against an in-memory mock (`js/mock.js`, `dev/`). Serving the root lets the mock load the built-in themes from `crates/host/themes`. The app embeds the UI at compile time, so rebuild to see UI changes in the real app.
- **Tests:** `cargo test --workspace` (114 tests). One more needs a downloaded model:
  ```powershell
  $env:DITTO_TEST_MODEL = "data\models\whisper\ggml-base.en.bin"; $env:DITTO_TEST_WAV = "some-speech.wav"
  cargo test -p ditto-modules --release transcribes_real_speech -- --ignored --nocapture
  ```
- **Headless helpers** (use `$env:DITTO_DATA` to point at a scratch data folder):
  - `ditto.exe --call <method> [json]` runs one API call without audio.
  - `ditto.exe --script steps.json` starts audio and runs `[["method", {args}, wait_ms], …]`, printing results and events.
  - `ditto.exe --dump-state` prints the UI state (used to refresh the browser mock).
  - `DITTO_DEBUG_TRIGGERS=1` logs what trigger listening hears.
  - `DITTO_DEBUG_AUDIO=1` logs each device's format and block sizes in low-latency mode.
  - `DITTO_DIAG=1` makes the UI log every element that changes size, plus the page's scroll position, to stderr. It found the 125%-scaling wobble.

## Known limits

- **Latency:** about 47 ms in the standard mode (10 ms blocks in and out, plus about 17 ms for the pitch shifter). **Settings › Audio › Low-latency mode** uses WASAPI low-latency shared mode (`IAudioClient3`) for the shortest blocks each driver allows; many USB mics stay at 10 ms there, so **Exclusive mic** takes the mic in exclusive mode (often 3 ms blocks). Measured here with a HyperX SoloCast and VB-Cable: 47.5 ms standard, about 37 ms low-latency, about 26 ms with the exclusive mic, of which 17.5 ms is the pitch shifter. Presets without pitch shifting land under 10 ms. Settings › About shows the mode in use; if a device refuses, Ditto falls back to the standard mode and says why.
- **The pitch shifter is the classic, cheap kind**: a little warbly on big shifts.
- **Trigger phrases go out over your mic too** (Ditto hears the word as you say it), and fire about half a second to a second after you finish speaking, unless you hold the optional **Trigger key** (Settings › Library & speech) while saying them: your voice stays off the mic and the clip plays right after you let go.
- **Not built yet:** AI voice in your own voice, and AI stem splitting for songs. Both need large model runtimes.
