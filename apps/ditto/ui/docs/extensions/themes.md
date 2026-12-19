# Themes

Open **Settings > Appearance** and select a theme to see its CSS. Try changing `--accent` in the editor. The preview updates as you type. If you started with a built-in theme, **Save** creates a copy called `custom` in `themes/custom/theme.css`.

## Working in a text editor

Create `themes/<name>/theme.css` in your data folder. The theme will appear in **Settings > Appearance**.

If you plan to share a `.vxpack`, choose **Extensions > New from template > Theme**. The template includes a manifest like this one.

```json
{ "id": "night-owl", "name": "Night Owl", "kind": "theme", "theme": { "file": "theme.css" } }
```

Ditto reloads the theme when you save the file.

## Colors and sizes

Set the variables you want to override on `:root`.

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

Ditto includes Barlow, Barlow Semi Condensed and Azeret Mono. You can also name any font installed on Windows, for example `--font-ui: "Segoe UI", sans-serif;`. Include a fallback for people who don't have the font installed. Ditto can't load fonts from a theme folder.

Module pages inherit the main theme colors automatically.

## Styling specific parts

Use `data-page` and `data-part` for selectors that need to work across releases. CSS class names can change.

To style one page, target the main area with a selector such as `[data-page="voice"]`. Other page IDs include `library`, `timewarp`, `vocoder`, `media`, `extensions` and `settings`. A module page from an extension uses `ext.<id>`, for example `[data-page="ext.voice-roulette"]`.

For individual controls, use `[data-part="fx-tile"]` or another part from this table.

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

## Checking your theme

Check that text is readable against its background, especially `--text` on `--surface` and `--accent-ink` on `--accent`. If you use `backdrop-filter` or animated backgrounds, try the theme while running a game to see how much GPU time it takes.
