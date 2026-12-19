# Builder effects

Suppose you use the same combination of pitch shift, distortion and echo in several presets. The Effect Builder lets you save that chain as one effect, with a knob for pitch and everything else set the way you like it. You can then choose it from **Add effect** or share it.

Open **Extensions > Build an effect** to start, or click **Edit** on an existing effect's card.

## Blocks

Each effect in the chain is a block. Ditto processes blocks from left to right. You can use built-in effects, code effects and other builder effects. A builder effect can't include itself.

Each block has the same settings as on the Voice page. Use **Earlier** and **Later** to change the order, or switch a block off to hear what it adds.

**Wet / dry** blends the processed signal with the sound going into the block. At 100% you hear only the processed signal. Try 50% on a distortion block to keep some of the original voice.

## Knobs

Check **Show as a knob on the effect** under a setting to make it adjustable from the Voice page. The knob appears on the tile and in the effect settings. Presets remember its value. Other settings keep the values you gave them in the builder.

## Movement

Under **Movement**, choose how a setting should change as you speak.

| Type | What it does | Speed setting |
|---|---|---|
| **LFO** | Sweeps the setting up and down in a smooth wave | How fast, 0.05 to 12 Hz |
| **Loudness** | Follows how loud you are: the louder you talk, the further the setting moves | Release, 20 to 1000 ms: how quickly it falls back when you go quiet |

Set **Target** to the setting you want to change. **Amount** is the distance from its starting value, in that setting's units. Positive values move it up and negative values move it down.

Try an LFO at 0.3 Hz on a filter cutoff for a slow wah, or a smaller sweep on Pitch Shift for a slight wobble. For distortion that gets stronger as you raise your voice, connect **Loudness** to Drive.

## Preview and save

**Preview** sends your live mic through the effect, either alone or after your current preset. People in the call can hear the preview too. Turn on **Clean voice** first if you want them to hear your unprocessed voice.

Click **Save** to keep the effect. **Save and add to my voice** also puts it at the end of your current preset.

## Editing the JSON

Ditto reloads `effects/user.<name>.json` when you save the file. Here's a complete example.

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

The [effect reference](effects) lists the IDs, ranges and units for the effects installed on your PC.
