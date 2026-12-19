# Making things for Ditto

You can add four kinds of things to Ditto. The first needs no code at all; the others are plain files you write in any text editor.

| Kind | What it can do | You write | Lives in |
|---|---|---|---|
| [Builder effect](builder.md) | A new voice effect made by chaining built-in effects, with your own knobs and movement | Nothing: Extensions › Build an effect | `effects/user.<name>.json` |
| [Theme](themes.md) | Recolour or restyle the whole app | CSS | `themes/<name>/theme.css`, or an extension |
| [Code effect](code-effects.md) | Any audio processing you can write: filters, distortion, delays, pitch tricks | WebAssembly (text `.wat`, or Rust, C, Zig… compiled to `.wasm`) | `extensions/<id>/` |
| [Module](modules.md) | A new page in the sidebar, hotkey actions, and control over presets, clips, the vocoder and Time-Warp | HTML, CSS and JavaScript | `extensions/<id>/` |

All paths are inside your data folder (Settings › Storage shows where it is).

## Getting started

- **Extensions › New from template** makes a working starter of a code effect, a module or a theme, already turned on. Open its folder with the **Folder** button on its card.
- Edit and save. Ditto notices changes about a second later and reloads the effect, page or theme. You don't need to restart.
- If something is wrong (a typo in `manifest.json`, a missing file, an effect that won't compile) the card shows the error in red.

## What every extension has

An extension is a folder in `extensions/` with a `manifest.json`:

```json
{
  "id": "voice-roulette",
  "name": "Voice Roulette",
  "version": "0.2.0",
  "author": "you",
  "description": "Switches to a random preset on a hotkey.",
  "kind": "module",
  "api": 1,
  "permissions": ["voice"],
  "module": { "entry": "index.html", "title": "Roulette" }
}
```

| Field | Required | Meaning |
|---|---|---|
| `id` | yes | Up to 64 letters, digits, `-`, `_` or `.`. Must be unique; it is how Ditto, presets and hotkeys refer to the extension. Don't change it after sharing. |
| `name` | yes | Shown on the card, in the effect list or in the sidebar. |
| `kind` | yes | `effect`, `module` or `theme`. Needs the matching section below. |
| `version` | no | Any text, e.g. `1.2.0`. Shown on the card. Default `1.0.0`. |
| `author`, `description` | no | Shown on the card and when someone installs it. |
| `api` | no | The extension API version it was written for. Currently `1`. Ditto refuses extensions that need a newer one. |
| `permissions` | no | What a module may do. See [permissions](modules.md#permissions). Effects and themes don't need any. |
| `effect` | for effects | See [code effects](code-effects.md#manifest). |
| `module` | for modules | See [modules](modules.md#manifest). |
| `theme` | for themes | `{ "file": "theme.css" }` |

File paths in the manifest are relative to the extension's folder and may not leave it.

## Safety

- Anything that appears in `extensions/` without going through Ditto (copied in by hand, unzipped, downloaded) stays **off** until you look at it and turn it on. Turning it on grants exactly the permissions its manifest lists.
- If an update asks for more permissions than you approved, it switches off until you approve again.
- Code effects run in a sandbox with no access to anything but their own memory: no files, no network, no clock. If one takes too long or crashes, Ditto bypasses it and shows a warning instead of glitching your audio.
- Module pages run in a locked-down frame. They can't reach the internet without the `network` permission, can't read your files, and can only talk to Ditto through `ditto.call`, which checks permissions on every request.
- Themes are CSS only. They can change how Ditto looks, not what it does.

## Sharing

Every card has a **Share** button that saves a `.vxpack` file. See [sharing](sharing.md).
