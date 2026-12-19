# Extending Ditto

Open **Extensions > Guide** in Ditto for the docs that shipped with your version. The **Effect reference** there lists the IDs and settings for every effect you have installed.

The app builds the guide from these files.

| Guide | When to use it |
| --- | --- |
| [Overview](../apps/ditto/ui/docs/extensions/index.md) | Choose an extension type and set up its manifest. |
| [Builder effects](../apps/ditto/ui/docs/extensions/builder.md) | Combine effects in the editor or edit the JSON by hand. |
| [Themes](../apps/ditto/ui/docs/extensions/themes.md) | Change colors and fonts or style a specific control with `data-part`. |
| [Code effects](../apps/ditto/ui/docs/extensions/code-effects.md) | Write a WebAssembly effect using the `.wat` or Rust examples and check the runtime limits. |
| [Modules](../apps/ditto/ui/docs/extensions/modules.md) | Add a page or hotkey action using the JavaScript SDK. Check permissions and sandbox restrictions here. |
| [Sharing](../apps/ditto/ui/docs/extensions/sharing.md) | Package extensions and presets in a `.vxpack` file. |

## Licensing your extensions

Ditto is licensed under the GNU GPL v3 (see [LICENSE](../LICENSE)). As an additional permission under section 7 of the GPL, you may make and share extensions (Builder effects, themes, code effects, modules and `.vxpack` files) that work with Ditto through the extension interfaces described here, under any license you choose, including closed-source ones. This doesn't apply to changes to Ditto itself.
