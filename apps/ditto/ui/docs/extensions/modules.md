# Modules

A module is a web page that becomes part of Ditto: it gets its own entry in the sidebar, can add hotkey actions, and can control presets, the Voice Library, the vocoder and Time-Warp through a small API. Modules are written in HTML, CSS and JavaScript.

Some things a module can do:

- A "voice roulette" that switches to a random preset on a hotkey, or every 30 seconds.
- A custom soundboard layout, or a sentence builder for one game's callouts.
- A stream tool that plays a clip when a hotkey or MIDI pad fires and counts how often.
- A bridge to an online service (with the `network` permission), such as reacting to chat.

**Extensions › New from template › Module** creates one with a page, a button and a "Random preset" hotkey action.

## Manifest

```json
{
  "id": "voice-roulette",
  "name": "Voice Roulette",
  "kind": "module",
  "permissions": ["voice"],
  "module": {
    "entry": "index.html",
    "title": "Roulette",
    "icon": "M12 3v18M3 12h18",
    "order": 50,
    "actions": [
      { "id": "spin", "name": "Spin the wheel" },
      { "id": "hold-robot", "name": "Robot while held", "hold": true }
    ]
  }
}
```

| Field | Meaning |
|---|---|
| `entry` | The page to load, relative to the folder. |
| `title` | Sidebar label. Defaults to the extension's name. |
| `icon` | Sidebar icon as SVG path data in a 24×24 box, drawn as a 1.8 px outline (like the built-in icons). Optional. |
| `order` | Position among the module pages; lower comes first. |
| `actions` | Things a hotkey, MIDI pad or the remote can trigger. `id` is yours; `name` is shown in Settings › Hotkeys. With `"hold": true` your page hears both the press and the release. |

Actions are named `ext.<extension id>.<action id>` everywhere else in Ditto (hotkeys, MIDI mappings, the remote control API).

## The page

Ditto loads your page from `http://dext.localhost/<id>/<entry>`. It can load its own files (scripts, styles, images, sounds) by relative path, and any file in its folder or subfolders.

Include the SDK in the `<head>`:

```html
<link rel="stylesheet" href="/_ditto/sdk.css">
<script src="/_ditto/sdk.js"></script>
```

`sdk.css` gives you Ditto's fonts and the user's theme colours as CSS variables (`--bg`, `--surface`, `--surface-2`, `--surface-3`, `--line`, `--line-2`, `--text`, `--text-2`, `--muted`, `--accent`, `--accent-ink`, `--info`, `--warn`, `--danger`, `--radius`), plus simple styles for `.card`, `.btn`, `.btn.primary`, `.row` and `.muted`. Colours update when the user changes theme.

Your page stays loaded while Ditto runs, even when another page is showing, so actions and timers keep working. When you save a file in the folder, Ditto reloads the page.

### What the page can't do

For safety the page runs in a sandboxed frame:

- No internet access (`fetch`, WebSocket, loading remote scripts or images) unless the manifest asks for `network` and the user approved it.
- No `localStorage`, cookies or IndexedDB: use `ditto.storage` instead.
- No `alert`, `confirm`, `prompt`, pop-up windows, form submission or nested frames. Build dialogs into the page.
- No access to files on the PC, other extensions, or Ditto's own pages.
- Microphone and camera access are blocked. Audio from your page plays on the PC's default output, not into Ditto's mixer. To play sound to the mic, record or import it into the Library and play it from there.

## The SDK

```js
// Call Ditto. Resolves with the result, or rejects with an Error explaining why.
const s = await ditto.call('state');

// Listen for events. Returns a function that stops listening.
const stop = ditto.on('action', ({ id, pressed }) => { /* … */ });

ditto.toast('Saved!');                       // a short message in Ditto, prefixed with your name

await ditto.storage.set('wins', 3);          // your own saved data
const wins = await ditto.storage.get('wins');
const all = await ditto.storage.get();       // everything you saved, as an object
```

### Events

| Event | Payload | When |
|---|---|---|
| `action` | `{ id, pressed }` | One of your manifest actions fired (hotkey, MIDI, remote). `pressed` is `false` on release, for hold actions only. |
| `state` | none | Something changed in Ditto: preset, bypass, mute, mixer. Call `state` to see what. |
| `theme` | `{ '--bg': …, … }` | The theme changed. The SDK already applies these to your page. |

### Storage

`ditto.storage` keeps JSON values under string keys, saved in `ext-data/<id>.json` in the data folder. It survives restarts and updates of your extension. Everything together may be up to 5 MB. Removing the extension doesn't delete it.

## Permissions

A module only gets what its manifest asks for and the user approved. Ask for as little as you need: people see the list when they install your module.

| Permission | Lets the module |
|---|---|
| none | `state`, `toast`, `storage.get`, `storage.set` |
| `voice` | Switch presets, turn Clean voice (bypass) and mute on and off |
| `library` | Search, read and play Voice Library clips; read collections and pads |
| `library.write` | Record, change and delete clips; change collections and pads |
| `vocoder` | Control the vocoder: pick and play songs, change its settings |
| `timewarp` | Trigger Time-Warp bindings and replays |
| `network` | Connect to the internet (any address) |

Calling something without the permission rejects with an error that names the missing permission.

## Methods

Call each with `ditto.call(method, args)`. Arguments in *italics* are optional.

### Always available

| Method | Arguments | Returns |
|---|---|---|
| `state` | | `{ presets: [{ id, name }], active_preset, bypass, muted }` |
| `toast` | `message` | Shows it (up to 200 characters). |
| `storage.get` | *`key`* | The value, `null`, or every value when no key is given. |
| `storage.set` | `key`, `value` | |

### voice

| Method | Arguments | Does |
|---|---|---|
| `voice.select_preset` | `id` | Switches preset. Returns `{ missing: [...] }`: effects the preset uses that aren't installed. |
| `voice.next_preset` | | Next preset in the list. |
| `voice.set_bypass` | `on` | Clean voice on or off. |
| `voice.set_muted` | `on` | Mutes or unmutes the mic. |

### library

A clip, as returned by these methods:

```js
{ id, title, kind: 'word' | 'phrase' | 'sound', tags: [...], delivery, trigger,
  favorite, takes, best, ms, gain_db, through_fx, plays, created,
  collections: [ids], on_pad, needs_title, playing }
```

`delivery` is empty or one of `neutral`, `question`, `emphatic`, `whisper`, `shout`. `ms` is the length of the best take.

| Method | Arguments | Returns / does |
|---|---|---|
| `library.list` | *`query`*, *`filter`* (`all`, `word`, `phrase`, `sound`, `favorites`, `untitled`, or `col:<collection id>`), *`tag`*, *`delivery`*, *`sort`* (`recent`, `az`, `plays`), *`limit`* | `{ total, items: [clip] }`. With a query, results are ranked by match and typos are allowed. |
| `library.get` | `id` | The clip, plus `take_list` (each take's length and waveform). |
| `library.facets` | | Counts per filter, tags and deliveries in use, totals. |
| `library.sentence` | `text` | `{ pieces: [{ text, clip }], missing: [words] }`: which clips would say the sentence. |
| `library.play` | `id`, *`take`* | Plays to the mic (and your ears, per the mixer). Returns a voice number for `stop` and `seek`. |
| `library.preview` | `id`, *`take`* | Same, but only you hear it. |
| `library.play_sequence` | `ids`, *`gap_ms`*, *`crossfade_ms`*, *`preview`* | Plays clips back to back, like the sentence builder. |
| `library.stop` | *`voice`* | Stops one sound, or everything. |
| `library.seek` | `voice`, `secs` | Jumps within a playing sound. |
| `library.now_playing` | | `[{ voice, clip, title, preview, pos, len }]` |
| `library.status` | | `{ recording, secs, playing: [clip ids] }` |
| `library.collections` | | `[{ id, name, count, pads }]` |
| `library.pads` | `id` (collection) | The clips on that collection's pads, each with its `pad` number. |

### library.write

| Method | Arguments | Does |
|---|---|---|
| `library.update` | `id`, then any of *`title`*, *`tags`*, *`kind`*, *`delivery`*, *`trigger`*, *`favorite`*, *`gain_db`*, *`through_fx`*, *`best`*, *`action`* | Changes the clip. `action: true` gives it a hotkey action. |
| `library.delete` | `id` | Deletes the clip and its audio. |
| `library.delete_take` | `id`, `take` | Deletes one take. |
| `library.record_start` | *`title`* | Starts recording from the mic. |
| `library.record_stop` | | Saves the recording; returns the clip. Untitled clips are named from speech if a model is installed. |
| `library.record_cancel` | | Throws the recording away. |
| `library.clip_that` | | Saves the last few seconds you said as a clip. |
| `library.save_sequence` | `ids`, `title` | Joins clips into one new clip. |
| `library.collection_create` | `name` | Returns the new collection. |
| `library.collection_rename` | `id`, `name` | |
| `library.collection_delete` | `id` | Deletes the collection (its clips stay). |
| `library.collection_add` | `id`, `clips` | Adds clip ids to a collection. |
| `library.collection_remove` | `id`, `clip` | |
| `library.set_pad` | `id` (collection), `pad` (from 1), *`clip`* | Puts a clip on a pad, or clears it without `clip`. |

### vocoder

| Method | Arguments | Does |
|---|---|---|
| `vocoder.list` | | The imported songs. |
| `vocoder.select` | `id` | Loads a song. |
| `vocoder.play`, `vocoder.pause`, `vocoder.toggle` | | Playback. |
| `vocoder.seek` | `secs` | |
| `vocoder.set_loop` | *`a`*, *`b`* (seconds) | Loops between A and B; leave both out to stop looping. |
| `vocoder.status` | | `{ song, playing, pos, … }` |
| `vocoder.settings` | | Current settings. |
| `vocoder.set_settings` | any of `mode` (`classic`, `synth`, `follow`), `carrier`, `backing`, `bands`, `attack_ms`, `release_ms`, `formant`, `sibilance`, `wet`, `dry`, `music`, `strength`, `replace_voice`, `gate`, `auto_level`, `speed` | Changes only what you pass. |
| `vocoder.tracks`, `vocoder.set_track` | *`track`* | A song's MIDI tracks, and which one is the melody. |
| `vocoder.melody`, `vocoder.extract_melody` | | The song's melody notes; find them in the audio. |

Importing, renaming and deleting songs are left to the user.

### timewarp

| Method | Arguments | Does |
|---|---|---|
| `timewarp.settings` | | The bindings and replay settings. |
| `timewarp.status` | | `{ phase, stoppable }`, where `phase` is `idle`, `holding`, `processing` or `playing`, and `stoppable` says whether `timewarp.stop` would end something. |
| `timewarp.hold` | `slot` (binding id), *`pressed`* | Same as holding (`true`) or releasing (`false`) that binding's key. |
| `timewarp.replay` | | Replays the last few seconds, or stops a replay that's playing. |
| `timewarp.stop` | | Stops a replay or warped playback now. |

## Example: voice roulette

`index.html`:

```html
<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <link rel="stylesheet" href="/_ditto/sdk.css">
  <script src="/_ditto/sdk.js"></script>
</head>
<body>
  <h1>Roulette</h1>
  <div class="card">
    <p>Now: <b id="now">…</b> · spins: <b id="spins">0</b></p>
    <button id="spin" class="btn primary">Spin</button>
  </div>
  <script src="main.js"></script>
</body>
</html>
```

`main.js`:

```js
let spins = 0;

async function show() {
  const s = await ditto.call('state');
  document.getElementById('now').textContent = s.presets.find((p) => p.id === s.active_preset)?.name ?? '?';
  document.getElementById('spins').textContent = spins;
}

async function spin() {
  const s = await ditto.call('state');
  const others = s.presets.filter((p) => p.id !== s.active_preset);
  const pick = others[Math.floor(Math.random() * others.length)];
  await ditto.call('voice.select_preset', { id: pick.id });
  spins += 1;
  await ditto.storage.set('spins', spins);
}

document.getElementById('spin').addEventListener('click', spin);
ditto.on('action', ({ id }) => { if (id === 'spin') spin(); });
ditto.on('state', show);   // also catches presets changed elsewhere

(async () => {
  spins = (await ditto.storage.get('spins')) ?? 0;
  show();
})();
```

## Debugging

- If the page doesn't appear in the sidebar, check its card on the Extensions page for an error, and that it's turned on.
- Errors from `ditto.call` reject the promise: wrap calls in `try`/`catch` and show the message.
- `ditto.toast(...)` is a quick way to see values while you work.
