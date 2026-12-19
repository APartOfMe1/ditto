# Builder effects

The Effect Builder makes a new effect out of the ones Ditto already has. No code. The result behaves like any built-in effect: it shows up in **Add effect**, works in presets, and can be shared.

Open it with **Extensions › Build an effect**, or **Edit** on a builder effect's card.

## Blocks

An effect is a row of **blocks**, run left to right, like a small preset inside one effect. Any effect can be a block: built-in effects, code effects, and other builder effects (but not the effect itself).

For each block you can set:

- **Its settings**, the same controls the effect has on the Voice page.
- **Wet / dry**: how much of the block's output replaces what went into it. 100% is only the block's output; 50% blends the two, which is handy for parallel distortion or subtle doubling.
- **On / off**, to compare without removing it.
- **Earlier / Later** to reorder.

## Knobs

Tick **Show as a knob on the effect** under any setting. That setting becomes one of the finished effect's own controls: it appears on the effect's tile and in its settings on the Voice page, and presets save it. Everything you didn't make a knob stays fixed at the value you set here.

## Movement

Movement makes a setting change by itself. Add one under **Movement**, then pick:

| Type | What it does | Speed setting |
|---|---|---|
| **LFO** | Sweeps the setting up and down in a smooth wave | How fast, 0.05 to 12 Hz |
| **Loudness** | Follows how loud you are: the louder you talk, the further the setting moves | Release, 20 to 1000 ms: how quickly it falls back when you go quiet |

**Target** is the setting it moves, and **Amount** is how far, in that setting's own units, up (positive) or down (negative) from where you set it. Examples:

- A filter's cutoff with an LFO at 0.3 Hz: a slow "wah".
- Drive amount with Loudness: grit only when you shout.
- Pitch Shift semitones with a small LFO: a wobbly, seasick voice.

## Trying it

**Preview** plays your voice through the effect as you edit, either on its own or after your current preset. Others hear the preview too, since it runs on your real voice; turn on Clean voice first if you'd rather they didn't.

**Save** keeps it. **Save and add to my voice** also adds it to the end of your current preset.

## The file

Builder effects are saved as JSON in `effects/user.<name>.json`. You can edit them by hand; Ditto reloads them when the file changes.

```json
{
  "id": "user.cave-demon",
  "name": "Cave Demon",
  "category": "Character",
  "description": "Low, gritty and echoing.",
  "author": "you",
  "version": 1,
  "blocks": [
    { "effect": "core.pitch", "params": { "semitones": -7 }, "wet": 1, "enabled": true },
    { "effect": "core.drive", "params": { "drive": 0.4 }, "wet": 0.6, "enabled": true },
    { "effect": "core.reverb", "params": { "size": 0.8 }, "wet": 0.35, "enabled": true }
  ],
  "knobs": [{ "block": 0, "param": "semitones", "name": "Depth" }],
  "mods": [{ "kind": "envelope", "rate": 120, "block": 1, "param": "drive", "depth": 0.4 }]
}
```

| Field | Meaning |
|---|---|
| `id` | `user.` followed by a short name. Presets refer to the effect by this. |
| `blocks[].effect` | Any effect id: `core.*` for built-ins, `ext.<id>` for code effects, `user.*` for builder effects. |
| `blocks[].params` | Setting id to value, in the setting's own units. Missing settings use the effect's default. |
| `blocks[].wet` | 0 to 1. |
| `knobs[]` | `block` (0-based index) and `param` to expose; `name` is the label (defaults to the setting's name). |
| `mods[]` | `kind` is `lfo` or `envelope`; `rate` is Hz for an LFO or release in ms for an envelope; `depth` is in the setting's units. |

Every effect's id and setting ids, with their ranges and units, are listed on the [effect reference](effects) page of this guide, generated from the effects you have installed.
