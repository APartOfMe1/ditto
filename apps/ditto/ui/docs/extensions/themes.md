# Themes

A theme is a CSS file that restyles Ditto. Most themes only change colours, which takes a dozen lines; you can also change fonts, sizes, corners and the look of individual parts.

## Three ways to make one

- **Settings › Appearance**: pick a theme, then edit its CSS in the box below and press Save. Editing a built-in theme saves your version as a new theme called `custom`, in `themes/custom/theme.css`. Changes preview live as you type.
- **A file**: create `themes/<name>/theme.css` in your data folder. It appears in Settings › Appearance.
- **An extension**, so it can be shared as a `.vxpack`: **Extensions › New from template › Theme** creates one with a manifest:

```json
{ "id": "night-owl", "name": "Night Owl", "kind": "theme", "theme": { "file": "theme.css" } }
```

Ditto reloads the theme when you save the file.

## Colours and sizes

Everything in Ditto is drawn from these variables. Set them on `:root`:

```css
:root {
  --bg: #101418;
  --surface: #171D23;
  --accent: #E0B354;
  --accent-ink: #101418;
}
```

| Variable | Used for |
|---|---|
| `--bg` | Page background |
| `--rail` | Left sidebar |
| `--surface`, `--surface-2`, `--surface-3` | Cards, then things on cards (inputs, buttons), then things on those |
| `--sunken` | Wells and pressed-in areas |
| `--line`, `--line-2`, `--line-3` | Borders, from faint to strong |
| `--text` | Main text |
| `--text-2` | Secondary text |
| `--muted` | Labels and hints |
| `--text-3` | Faintest text, disabled things |
| `--accent` | The highlight colour: active items, primary buttons, meters |
| `--accent-ink` | Text on top of the accent colour |
| `--accent-soft` | A lighter accent for hover states |
| `--accent-tint` | A dark wash of the accent for selected backgrounds |
| `--info`, `--info-tint` | Readouts such as latency |
| `--warn`, `--warn-tint` | Warnings and meter peaks |
| `--danger` | Recording, delete, mute |
| `--track` | Empty part of sliders and meters |
| `--font-ui`, `--font-display`, `--font-mono` | Body text, titles, numbers |
| `--radius-s`, `--radius`, `--radius-l` | Corner rounding, small to large |
| `--gap`, `--pad` | Space between cards, and around the page |
| `--rail-w` | Sidebar width |

Ditto bundles Barlow, Barlow Semi Condensed and Azeret Mono. Any font installed on Windows also works by name, for example `--font-ui: "Segoe UI", sans-serif;`. A theme can't load font files from its folder, so anyone using a theme with another font needs that font installed; list a fallback after it.

Module pages made by extensions follow your theme's main colours automatically.

## Styling specific parts

For more than colours, target parts of the app with these stable hooks. They are kept the same between Ditto versions, unlike class names, which may change.

- `[data-page="voice"]` (also `library`, `timewarp`, `vocoder`, `extensions`, `settings`, or a module's id) is on the main area, so you can style one page.
- `[data-part="…"]` marks individual parts:

| Part | What it is |
|---|---|
| `status` | The top bar: input, output, Hear myself, Clean voice |
| `device-in`, `device-out`, `hear-myself`, `clean-voice` | Those controls one by one |
| `nav-item` | Sidebar entries |
| `presets`, `preset-actions` | Preset list; Save as and Share buttons |
| `fx-tile`, `fx-detail` | Effect tiles in the chain; the selected effect's settings |
| `mixer` | The mixer (each strip also has `data-bus="<channel id>"`) |
| `now-playing` | The Library's now-playing bar |
| `timewarp-live`, `timewarp-editor`, `timewarp-replay` | Time-Warp's status strip, binding editor and replay card |
| `vocoder-mode`, `vocoder-deck`, `vocoder-controls` | Vocoder mode switch, player and settings |
| `extension-card`, `extension-page` | Cards on the Extensions page; a module's page |
| `effect-builder`, `builder-inspector` | The Effect Builder |
| `route-notice` | Warnings about mixer routing |

```css
/* Bigger effect tiles, square corners */
[data-part="fx-tile"] { min-height: 150px; border-radius: 0; }

/* A different background just on the Vocoder page */
[data-page="vocoder"] { background: radial-gradient(circle at top, #1b2433, var(--bg) 60%); }
```

## Tips

- Start from a built-in theme in Settings › Appearance and change a few colours; the editor shows its full CSS.
- Keep enough contrast between `--text` and `--surface`, and between `--accent` and `--accent-ink`.
- Heavy effects such as `backdrop-filter` or animated backgrounds cost GPU time, which games need too.
