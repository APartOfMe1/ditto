# Extending Ditto

If you want to combine effects you already use, start with the Effect Builder. For a custom filter, start with a code effect. If you want a soundboard with your own layout, build a module.

| Guide | What you can build | Where to edit it |
|---|---|---|
| [Builder effects](builder.md) | A chain of effects with its own knobs and modulation | **Extensions > Build an effect** or `effects/user.<name>.json` |
| [Themes](themes.md) | Custom colors, fonts and layouts | `themes/<name>/theme.css` or a theme extension |
| [Code effects](code-effects.md) | A filter, delay or other audio processor in WebAssembly | `.wat` or `.wasm` files in `extensions/<id>/` |
| [Modules](modules.md) | A sidebar page with hotkey actions and access to Ditto's API | HTML, CSS and JavaScript in `extensions/<id>/` |

Paths start in your data folder. You can find it in **Settings > Storage**.

## Getting started

Choose **Extensions > New from template** and pick a code effect, module or theme. Ditto enables the example right away. Click **Folder** on its card to open the files in your editor.

Save a change and give Ditto a second to reload. If nothing changes, check the card for errors in red. A typo in `manifest.json`, a missing file or a compiler error can stop a reload.

## Manifest

Each folder under `extensions/` needs a `manifest.json`. This example adds a page called Roulette and requests permission to switch voice presets.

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

## Permissions and safety

If you copy an extension into `extensions/` yourself, Ditto leaves it off. Review the permissions on its card before you enable it. If an update requests additional permissions, Ditto disables the extension until you approve them.

Code effects have access only to their own memory. They can't read files, use the network or check the clock. If an effect crashes or takes too long, Ditto bypasses it and shows a warning.

Modules run in a sandboxed frame. They can't read your files and need the `network` permission to go online. Ditto checks permissions on each `ditto.call` request. Themes contain only CSS.

## Sharing

Click **Share** on the extension's card to save a `.vxpack`. See [Sharing](sharing.md) to include presets or bundle several extensions.
