# Ditto

A free, open-source voice changer and soundboard for Windows.

Change your voice in Discord, play a clip in game, or replay what you just said at half speed. Ditto processes your voice and transcribes clips on your PC.

[Download the latest release](https://github.com/APartOfMe1/ditto/releases/latest) · [Getting started](#getting-started) · [Extensions](docs/EXTENSIONS.md) · [Building from source](docs/DEVELOPING.md)

![Ditto’s Voice page with the effect chain and mixer](docs/images/voice.png)

## Getting started

### Installation

Ditto runs on 64-bit Windows 10 and 11. Pick one of the two downloads on the [releases page](https://github.com/APartOfMe1/ditto/releases/latest).

- **Installer** (`-setup.exe`) adds Ditto to your Start menu and desktop.
- **Portable** (`-portable.exe`) runs from any folder, including a USB drive. To keep your settings and clips with the app, create a `data` folder next to the executable.

Both versions check for updates. Click **Update** when you're ready to install one.

### Setting up voice chat

Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) first. The device names look backwards at first glance. Ditto sends audio into the cable, and your chat app listens at the other end.

| Where | Setting | Device |
| --- | --- | --- |
| Ditto | In | Your microphone |
| Ditto | Out | CABLE Input |
| Discord | Settings > Voice & Video > Input Device | CABLE Output |

For in-game chat, select **CABLE Output** as the game's microphone too.

Pick a preset in Ditto and click **Hear myself** to try it out. If you can hear yourself but nobody else can, [check the routing](#troubleshooting).

## Features

### Voice effects and presets

Start with a pitch shift, add a little reverb, and save the combination as a preset. Assign it a hotkey to switch voices without leaving your game.

There are 24 effects to choose from, including EQ, noise suppression, a harmonizer and a radio effect. The mixer lets you decide what you hear in your headphones and what everyone else hears in chat.

### Soundboard and recording

Press a hotkey to record a clip. Ditto trims it and uses speech recognition to name it. When you want to play it again, press **Ctrl+Space** and search for a few words you remember saying.

Put your favorites on soundboard pads, string clips together into sentences, or set a phrase that plays a clip when you say it.

<img src="docs/images/library.png" alt="The Library with saved clips and soundboard pads" width="560">

### Time-Warp

Hold a key, say something, and let go. Ditto plays it back faster, slower, or in reverse. You can also have the pitch change with the speed, like a tape recording.

Forgot to hold the key? You can replay the last few seconds of your mic, too.

### Media playback

Play audio from YouTube, a web page, or another app through your mic. They all share a queue. For a YouTube video, set a cue point to skip straight to the part you want people to hear.

<img src="docs/images/media.png" alt="The Media page and playback queue" width="560">

### Vocoder

Load a song or MIDI file and sing along. You can run your voice through a vocoder, play the melody on a synth, or tune your voice to the song's notes. Ditto accepts MP3, WAV, OGG and FLAC audio.

<img src="docs/images/vocoder.png" alt="Vocoder controls and song player" width="560">

### Controllers and remotes

Use MIDI pads to trigger actions and knobs to adjust volume or effect settings. You can also control Ditto from a Stream Deck or open the local remote page on your phone.

## Extensions and themes

If you use the same chain of effects in several presets, save it as a single effect in the Effect Builder. You choose which settings get their own knobs.

For custom audio processing, write an effect in WebAssembly. You can also add pages and hotkey actions with HTML and JavaScript, or change the look of Ditto with CSS.

The [extension guide](docs/EXTENSIONS.md) includes examples and explains how to share your work as a `.vxpack` file.

## Privacy and storage

Voice processing and speech recognition run locally. Ditto connects to the internet to check for updates, download speech models and play online media. Extensions can also request network access.

By default, Ditto stores your settings, presets, clips, songs and models in `%LOCALAPPDATA%\Ditto`. Open **Settings > Storage** to find or move that folder. If you're using portable mode, copy the `data` folder along with the executable when you switch PCs.

## Troubleshooting

| Problem | What to check |
| --- | --- |
| Nobody can hear me in Discord | Check that VB-Cable is installed. Ditto's **Out** should be **CABLE Input** and Discord's input should be **CABLE Output**. |
| Audio crackles or cuts out | Click **Restart audio** in **Settings > Audio**. If it keeps happening, turn off **Low-latency mode**. You can check the dropout count in **Settings > App & startup**. |
| Another app can't use the microphone | Turn off **Exclusive mic** under **Low-latency mode** to share the mic with other apps. |
| I closed the window and Ditto is still running | Click the system tray icon to reopen Ditto or right-click it to quit. |

## Contributing

[Report a bug or suggest a feature](https://github.com/APartOfMe1/ditto/issues). For build instructions and a tour of the code, see [Developing Ditto](docs/DEVELOPING.md).

## License

Ditto is free software under the [GNU General Public License v3](LICENSE).
