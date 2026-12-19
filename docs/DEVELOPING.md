# Developing Ditto

## Build on Windows

Install Rust 1.84 or later and the Visual Studio C++ build tools. The whisper.cpp build uses the copy of CMake that comes with the build tools.

Build and launch Ditto from the repository root.

```powershell
cargo build --release -p ditto
.\target\release\ditto.exe
```

The executable includes the UI, fonts, themes and whisper.cpp. We link the C runtime statically in `.cargo/config.toml`, so you don't need the Visual C++ Redistributable. You do need WebView2, which ships with Windows 11 and recent versions of Windows 10.

If a build fails in a OneDrive checkout, check whether OneDrive marked directories under `target\` read-only. This clears the flag on those directories.

```powershell
Get-ChildItem target -Recurse -Directory | % { $_.Attributes = $_.Attributes -band -bnot [IO.FileAttributes]::ReadOnly }
```

## Layout

```
crates/engine     audio I/O (cpal, plus a low-latency WASAPI backend), graph, buses, ducking, lock-free params, stats
crates/effects    built-in effects
crates/host       settings, presets, hotkeys, MIDI, modules, extensions, Effect Builder, WASM sandbox, data folder
crates/modules    Library, Time-Warp, Vocoder, Media, speech worker
crates/strings    the app's text (see below)
crates/whisper    whisper.cpp (vendored in third_party/) behind a tiny C shim
apps/ditto        the Tauri app: API, updater, remote server, extension protocol, UI in apps/ditto/ui
installer         the Inno Setup script for the installer
```

## Preview the UI

For UI work you can skip the Rust build. Run `python -m http.server 5174` from the repository root and open [the browser preview](http://localhost:5174/apps/ditto/ui/). Serving the whole repo lets the preview load themes from `crates/host/themes`.

The preview uses sample data from `js/mock.js` and `dev/`. Run `python tools/remote_mock.py` to preview the phone remote. Rebuild the desktop app when you're ready to test your changes there. It embeds the UI at compile time.

If a change affects a README screenshot, replace the image in `docs/images/` using the browser preview and the default theme. That keeps personal clips out of the screenshots.

## Edit the app's text

Look up the page in [en.json](../apps/ditto/ui/strings/en.json). This file also contains effect names and settings under `effects`, hotkey labels and text for the phone remote. Here's a sample from the Library.

```json
{
  "library": {
    "record": "Record",
    "saved_title": "Saved “{title}”",
    "count_clips": { "one": "{count} clip", "other": "{count} clips" }
  }
}
```

Edit the values and rebuild. Keep the keys and placeholders intact. For example, Ditto fills in `{title}` when you save a clip and chooses `one` or `other` according to the count. A few messages also support `<b>bold</b>`. Translations use the same keys and structure.

The two calls below look up the same message.

- JavaScript (`js/i18n.js`) uses `t('library.saved_title', { title })`.
- Rust (`ditto-strings`) uses `tr!("library.saved_title", title = name)`.

Run `cargo test -p ditto-strings` to catch missing or unused keys and mismatched placeholders.

## Tests

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs both commands on each push to `master`. To run the optional transcription test, point these variables at a downloaded model and a WAV file containing speech.

```powershell
$env:DITTO_TEST_MODEL = "data\models\whisper\ggml-base.en.bin"
$env:DITTO_TEST_WAV = "some-speech.wav"
cargo test -p ditto-modules --release transcribes_real_speech -- --ignored --nocapture
```

## Headless helpers and debug switches

Set `$env:DITTO_DATA` to a scratch folder to keep test runs away from your own data.

- `ditto.exe --call <method> [json]` runs one API call without audio.
- `ditto.exe --script steps.json` starts audio and runs `[["method", {args}, wait_ms], …]`, printing results and events.
- `ditto.exe --dump-state` prints the UI state (used to refresh the browser mock).
- `DITTO_DEBUG_TRIGGERS=1` logs what trigger listening hears.
- `DITTO_DEBUG_AUDIO=1` logs each device's format and block sizes in low-latency mode.
- `DITTO_DIAG=1` makes the UI log every element that changes size, plus the page's scroll position, to stderr.
- `DITTO_UPDATE_URL=<url>` points the update check at another "latest release" JSON (same shape as GitHub's), for testing updates against a local server.

## Audio latency

The standard backend uses 10 ms blocks for both input and output. Under **Settings > Audio**, **Low-latency mode** asks WASAPI (`IAudioClient3`) for the shortest shared-mode blocks each driver supports. Many USB mics still use 10 ms blocks in shared mode. **Exclusive mic** often brings that down to 3 ms, but other apps lose access to the mic.

These measurements used a HyperX SoloCast and VB-Cable with pitch shifting enabled.

| Mode | Latency |
| --- | --- |
| Standard | 47.5 ms |
| Low latency | About 37 ms |
| Low latency with exclusive mic | About 26 ms |

The pitch shifter accounts for 17.5 ms of those totals. With the exclusive mic and no pitch shifting, latency fell below 10 ms on this setup.

If a device rejects low-latency mode, Ditto falls back to standard mode. Check **Settings > App & startup** for the reason.

## Speech recognition

Download the `base.en` model (142 MB) from **Settings > Library & speech**. Ditto saves it under `data\models\whisper`. The speech worker loads the model on demand, uses one to four CPU threads and unloads it after 90 seconds of inactivity. With trigger phrases enabled, the worker transcribes one utterance at a time and skips silence.

## Where Ditto looks for data

`crates/host/src/storage.rs` resolves the data folder in this order.

1. `DITTO_DATA` overrides all other locations. Use it for test runs.
2. For portable copies, check beside the executable for `portable.json` or a `data` folder. The JSON file can point to a different location.
3. Otherwise, Ditto uses `%LOCALAPPDATA%\Ditto`. If you've moved the folder in Settings, `location.json` records the new path.

## Updates

The updater (`apps/ditto/src/update.rs`) checks GitHub's `releases/latest` endpoint ten seconds after launch and daily after that. You can disable checks in Settings. Clicking **Update** starts the download. Ditto checks it against `SHA256SUMS.txt` from the same release.

### Portable copies

Ditto downloads the file ending in `-portable.exe` beside the running executable. It renames the running copy to `ditto.exe.old`, moves the download into place and starts it with `--updated-from <pid>`. The new process waits for the old one to exit before deleting the `.old` file.

### Installed copies

Ditto recognizes an installation by matching its folder against the installer's uninstall entry. It downloads the file ending in `-setup.exe`, runs it with `/VERYSILENT /relaunch=1 /waitpid=<pid>` and exits. The installer waits for that process to finish and relaunches Ditto after installation.

## Changelog

For each user-facing change, add a bullet under `Unreleased` in [CHANGELOG.md](../CHANGELOG.md). Use the headings `New`, `Improved` and `Fixed` as needed. Describe what changed from the user's point of view.

`apps/ditto/src/changelog.rs` embeds those notes for Settings and the **What's new** window. The release workflow uses the same section for the GitHub release.

## Releasing

1. In `CHANGELOG.md`, rename `## Unreleased` to `## <version> - <YYYY-MM-DD>`, and set the same version in the workspace `Cargo.toml`.
2. Commit the changes, then run `git tag v<version>` followed by `git push origin v<version>`.
3. `.github/workflows/release.yml` checks that the tag, Cargo.toml and the changelog agree, builds `ditto.exe`, wraps it in the installer, and publishes the portable exe, the installer, `SHA256SUMS.txt` and `CHANGELOG.md`.

To build the installer locally, install [Inno Setup](https://jrsoftware.org/isinfo.php) and run:

```powershell
ISCC "-DAppVersion=1.2.0" "-DSourceExe=$PWD\target\release\ditto.exe" installer\ditto.iss
```

It writes `target\installer\ditto-setup.exe`.
