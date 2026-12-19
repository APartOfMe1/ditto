# Code effects

A code effect is your own audio processing, compiled to WebAssembly. Once it's on, it appears in **Add effect** like a built-in: it can be in presets, in builder effects, and its settings get controls drawn automatically.

You can write it as WebAssembly text (`.wat`), which Ditto compiles itself when you save, or in a language that compiles to WebAssembly (Rust, C, Zig, AssemblyScript) and point the manifest at the `.wasm` file.

**Extensions › New from template › Code effect** creates a working one: a gain and a "darken" low-pass filter in `effect.wat`.

## Manifest

```json
{
  "id": "warm-gain",
  "name": "Warm Gain",
  "kind": "effect",
  "description": "Gain with a gentle low-pass.",
  "effect": {
    "file": "effect.wat",
    "category": "Tone",
    "params": [
      { "id": "gain", "name": "Gain", "min": -24, "max": 24, "default": 0, "unit": "dB", "primary": true },
      { "id": "tone", "name": "Darken", "min": 0, "max": 1, "default": 0, "primary": true },
      { "id": "mode", "name": "Mode", "type": "choice", "options": ["Soft", "Hard"], "default": 0 },
      { "id": "on", "name": "Boost", "type": "bool", "default": 0 }
    ]
  }
}
```

| Field | Meaning |
|---|---|
| `file` | The `.wat` or `.wasm` file, relative to the folder. |
| `category` | The group it's listed under in Add effect. Use an existing one (Character, Dynamics, Input, Modulation, Performance, Space, Time, Tone, Utility, Voice) or your own. Default: Extensions. |
| `params` | The settings, in order. Ditto draws a control for each. |

Each setting:

| Field | Meaning |
|---|---|
| `id` | Short name, used by presets, builder effects and MIDI mappings. Keep it stable. |
| `name` | Label. Defaults to the id. |
| `type` | `float` (default), `int`, `bool` or `choice`. |
| `min`, `max`, `default` | Range and starting value (for `float` and `int`). |
| `unit` | Shown after the value. `dB`, `Hz`, `ms`, `st` (semitones) and `%` are formatted nicely; anything else is shown as written. A `float` whose `min` is above 0 and whose `max` is at least 50 times `min` (a frequency range, say) gets a logarithmic control. |
| `options` | For `choice`: the names of the choices. |
| `primary` | Show it as a knob on the effect's tile. |

Your code receives each setting as a 32-bit float, in its own units: a `float` or `int` as its value (an `int` is a whole number), a `bool` as 0 or 1, a `choice` as the index of the chosen option (0, 1, 2…).

## How it runs

Ditto gives your effect the voice in **blocks**: short runs of mono samples, usually 480 at a time at 48 kHz (10 ms), sometimes fewer. Samples are 32-bit floats, normally between −1 and 1. You change them in place.

Each time your effect appears in a chain it gets its own instance, with its own memory, so anything you keep between blocks (filter state, delay lines) is per instance.

## The interface (ABI v1)

Your WebAssembly module must export:

| Export | Called | Does |
|---|---|---|
| `memory` | | Your linear memory. |
| `ditto_prepare(sample_rate: f32, max_block: i32) -> i32` | When audio starts or the device changes | Set up for this sample rate and clear your state. Return a pointer (byte offset in `memory`) to room for `max_block` floats. That is the audio buffer. |
| `ditto_process(n: i32)` | Every block | Process the first `n` floats of the audio buffer in place. |

And may export:

| Export | Does |
|---|---|
| `ditto_params() -> i32` | Return a pointer to room for one float per setting, in manifest order. Ditto writes the current values there before every block. |
| `ditto_latency() -> i32` | How many samples of delay your effect adds (for look-ahead or block-based processing). Ditto shows it and accounts for it. Read after `ditto_prepare`. |
| `ditto_reset()` | Clear your state (delay lines, envelopes) without changing anything else. Called when the chain restarts. |

A module that imports anything (functions, memory, globals) is refused.

## Limits

These keep a bad or slow effect from glitching your audio or freezing Ditto.

| Limit | Value |
|---|---|
| Work per block | About 2,000 WebAssembly instructions per sample. Plenty for filters, waveshapers, delays, envelopes and small FFTs. |
| `ditto_prepare` | Up to 100 million instructions, so you can fill tables (sine, window) there. |
| `ditto_reset` | Up to 10 million instructions. |
| Output | Clamped to ±4.0. NaN and infinity become silence. |
| Access | None: no imports means no files, network, clock or random numbers. Use your own pseudo-random generator if you need noise. |

If an effect goes over its budget or crashes (a WebAssembly trap such as an out-of-bounds read or division by zero), Ditto stops calling it and passes the audio through unchanged, and a message names the extension. Fix the code and save: reloading brings it back.

## Example in WebAssembly text

A soft-clipping drive with one setting. It keeps settings at byte 0 and the audio buffer at byte 64.

```wat
(module
  (memory (export "memory") 1)
  (func (export "ditto_prepare") (param $sr f32) (param $max i32) (result i32)
    (i32.const 64))
  (func (export "ditto_params") (result i32) (i32.const 0))
  (func (export "ditto_process") (param $n i32)
    (local $i i32) (local $p i32) (local $x f32) (local $k f32)
    ;; setting 0: drive, 1..20
    (local.set $k (f32.load (i32.const 0)))
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (local.set $p (i32.add (i32.const 64) (i32.shl (local.get $i) (i32.const 2))))
        (local.set $x (f32.mul (f32.load (local.get $p)) (local.get $k)))
        ;; x / (1 + |x|): a smooth clip
        (f32.store (local.get $p)
          (f32.div (local.get $x) (f32.add (f32.const 1) (f32.abs (local.get $x)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next))))
)
```

with `"params": [{ "id": "drive", "name": "Drive", "min": 1, "max": 20, "default": 4, "primary": true }]`.

WebAssembly has `sqrt`, `abs`, `min`, `max`, `floor` and `ceil` built in, but no `sin`, `exp` or `log`. In `.wat`, use approximations or tables filled in `ditto_prepare`; in Rust, the `libm` crate provides them without imports.

## Example in Rust

`Cargo.toml`:

```toml
[package]
name = "tremolo"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
libm = "0.2"

[profile.release]
opt-level = 3
```

`src/lib.rs`:

```rust
// A tremolo: settings 0 = rate (Hz), 1 = depth (0..1).
const MAX: usize = 16384; // the largest max_block Ditto uses
static mut BUF: [f32; MAX] = [0.0; MAX];
static mut PARAMS: [f32; 2] = [0.0; 2];
static mut PHASE: f32 = 0.0;
static mut RATE: f32 = 48_000.0;

#[no_mangle]
pub extern "C" fn ditto_prepare(sample_rate: f32, _max_block: i32) -> *mut f32 {
    unsafe {
        RATE = sample_rate;
        PHASE = 0.0;
        core::ptr::addr_of_mut!(BUF) as *mut f32
    }
}

#[no_mangle]
pub extern "C" fn ditto_params() -> *mut f32 {
    unsafe { core::ptr::addr_of_mut!(PARAMS) as *mut f32 }
}

#[no_mangle]
pub extern "C" fn ditto_reset() {
    unsafe { PHASE = 0.0 }
}

#[no_mangle]
pub extern "C" fn ditto_process(n: i32) {
    unsafe {
        let (rate, depth) = (PARAMS[0], PARAMS[1]);
        let step = rate / RATE;
        let buf = &mut *core::ptr::addr_of_mut!(BUF);
        for s in &mut buf[..(n as usize).min(MAX)] {
            let lfo = 0.5 + 0.5 * libm::sinf(PHASE * core::f32::consts::TAU);
            *s *= 1.0 - depth * lfo;
            PHASE = (PHASE + step) % 1.0;
        }
    }
}
```

Build it with `cargo build --release --target wasm32-unknown-unknown` (add the target once with `rustup target add wasm32-unknown-unknown`), copy `target/wasm32-unknown-unknown/release/tremolo.wasm` into the extension folder, and set `"file": "tremolo.wasm"` with these settings:

```json
"params": [
  { "id": "rate", "name": "Rate", "min": 0.5, "max": 12, "default": 5, "unit": "Hz", "primary": true },
  { "id": "depth", "name": "Depth", "min": 0, "max": 1, "default": 0.6, "primary": true }
]
```

The buffer must hold `max_block` samples. Ditto currently prepares effects with a `max_block` of 16384, so size static buffers for that, or allocate in `ditto_prepare`.

## Tips

- Clear all state in `ditto_prepare`; the sample rate may have changed.
- Smooth settings that cause clicks when they jump (gain, cutoff) over a few milliseconds instead of applying them instantly.
- Turn on Hear myself to listen as you work. Others hear your effect too while it's in your current preset, so try it in a preset you aren't using live, or mute your mic in the call.
- An effect only processes your voice. To play sounds, use a [module](modules.md) with the Library.
