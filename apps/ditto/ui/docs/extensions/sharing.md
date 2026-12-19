# Sharing

Anything you make can be shared as one `.vxpack` file.

## Making a pack

Press **Share** on a card on the Extensions page and choose where to save. Builder effects, code effects, modules and themes can all be shared this way.

Presets are shared differently: **Share preset** on the Voice page copies the preset as text, which a friend pastes with **Import** above their preset list. To ship presets with your effects, put the preset files (from `presets/` in your data folder) in a pack's `presets/` folder.

A `.vxpack` is an ordinary zip file, so you can also make one by hand:

```
my-pack.vxpack
├── manifest.json        ← one extension at the root…
├── effect.wat
└── README.md
```

or several things at once:

```
night-kit.vxpack
├── night-owl/           ← extension folders, each with a manifest.json
│   ├── manifest.json
│   └── theme.css
├── roulette/
│   ├── manifest.json
│   ├── index.html
│   └── main.js
├── effects/             ← builder effects
│   └── user.cave-demon.json
└── presets/             ← presets
    └── demon-radio.json
```

A pack may be up to 200 MB unpacked.

## Installing

Drop the file onto Ditto's window, or use **Extensions › Install .vxpack**. Ditto first shows what's inside and every permission it asks for; nothing is installed until you agree.

- Installing an extension with the same `id` as one you have replaces it. That's how updates work: bump `version` and share again. Its saved storage is kept.
- If an update asks for new permissions, it stays off until the user approves them.
- A preset that uses effects the other person doesn't have still loads; Ditto lists what's missing. Put builder or code effects in the same pack as the presets that use them.

## Before you share

- Give it a clear `name`, `description` and `author`, and a `version`.
- Ask for as few permissions as possible.
- Include a `README.md` saying what it does and how to use it; it's shipped with the pack.
- For code effects written in Rust or C, ship the compiled `.wasm`. Including the source is kind but optional.
