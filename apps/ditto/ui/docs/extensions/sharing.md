# Sharing extensions and presets

To share a single builder effect, code effect, module or theme, click **Share** on its card under **Extensions** and save the `.vxpack` file.

For a preset, click **Share preset** on the Voice page and send the copied text. The other person can paste it using **Import** above their preset list.

## Making a pack

If your preset uses custom effects, bundle them together. Otherwise the preset will still load, but Ditto will list the missing effects.

A `.vxpack` is a ZIP archive with a 200 MB limit after extraction. For one extension, put `manifest.json` at the root.

```
my-pack.vxpack
├── manifest.json        ← one extension at the root
├── effect.wat
└── README.md
```

For several extensions, give each one its own folder. Copy preset files from `presets/` in your data folder into the pack's `presets/` folder.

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

## Installing and updating

Drop the pack onto Ditto or choose **Extensions > Install .vxpack**. Review the contents and requested permissions before you confirm the installation.

Ditto replaces an existing extension with the same `id` and keeps its saved data. To publish an update, keep the `id`, increase `version` and share the pack again. If the update requests extra permissions, the extension stays off until the user approves them.

## Before you share

Check the `name`, `description`, `author` and `version` in the manifest. Request only the permissions you use. Include a `README.md` with instructions for anyone installing the pack.

For effects written in Rust or C, include the compiled `.wasm` file. You can include the source too.
