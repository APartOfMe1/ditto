# Code effects

Choose **Extensions > New from template > Code effect** to start with a gain control and a low-pass filter called Darken. Open `effect.wat` and save a change. Ditto compiles the WebAssembly text each time you save.

If you prefer Rust, C, Zig or AssemblyScript, compile your effect to `.wasm` and point the manifest at that file.

Once enabled, the effect appears in **Add effect**. You can use it in presets and builder effects. Ditto creates the controls from the settings in your manifest.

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

Each entry in `params` describes one setting.

| Field | Meaning |
|---|---|
| `id` | Short name, used by presets, builder effects and MIDI mappings. Keep it stable. |
| `name` | Label. Defaults to the id. |
| `type` | `float` (default), `int`, `bool` or `choice`. |
| `min`, `max`, `default` | Range and starting value (for `float` and `int`). |
| `unit` | Shown after the value. `dB`, `Hz`, `ms`, `st` (semitones) and `%` are formatted nicely; anything else is shown as written. A `float` whose `min` is above 0 and whose `max` is at least 50 times `min` (a frequency range, say) gets a logarithmic control. |
| `options` | For `choice`: the names of the choices. |
| `primary` | Show it as a knob on the effect's tile. |

Ditto passes every setting as a 32-bit float. A `float` or `int` keeps its numeric value, a `bool` becomes 0 or 1, and a `choice` becomes the zero-based index of the selected option.

## How it runs

At 48 kHz, a typical call gives you 480 mono samples, or 10 ms of audio. Blocks can be shorter, so process exactly the `n` samples you receive. Each sample is a 32-bit float, usually between -1 and 1. Write the result back into the same buffer.

If a preset uses your effect twice, Ditto creates two instances. Each has its own memory for filter state, delay lines and anything else you keep between blocks.

## The interface (ABI v1)

Required exports

| Export | Called | Does |
|---|---|---|
| `memory` | | Your linear memory. |
| `ditto_prepare(sample_rate: f32, max_block: i32) -> i32` | When audio starts or the device changes | Set up for this sample rate and clear your state. Return a pointer (byte offset in `memory`) to room for `max_block` floats. That is the audio buffer. |
| `ditto_process(n: i32)` | Every block | Process the first `n` floats of the audio buffer in place. |

Optional exports

| Export | Does |
|---|---|
| `ditto_params() -> i32` | Return a pointer to room for one float per setting, in manifest order. Ditto writes the current values there before every block. |
| `ditto_latency() -> i32` | How many samples of delay your effect adds (for look-ahead or block-based processing). Ditto shows it and accounts for it. Read after `ditto_prepare`. |
| `ditto_reset()` | Clear your state (delay lines, envelopes) without changing anything else. Called when the chain restarts. |

Ditto rejects modules that import functions, memory or globals.

## Limits

| Limit | Value |
|---|---|
| Work per block | About 2,000 WebAssembly instructions per sample. Plenty for filters, waveshapers, delays, envelopes and small FFTs. |
| `ditto_prepare` | Up to 100 million instructions, so you can fill tables (sine, window) there. |
| `ditto_reset` | Up to 10 million instructions. |
| Output | Clamped to ±4.0. NaN and infinity become silence. |
| Access | None: no imports means no files, network, clock or random numbers. Use your own pseudo-random generator if you need noise. |

If the effect exceeds its budget or traps (for example, by reading past the end of memory), Ditto passes the audio through unchanged and shows which extension failed. Save the corrected file to reload the effect.

## Example in WebAssembly text

This soft clipper has one Drive control. It stores the parameter at byte 0 and starts the audio buffer at byte 64.

```wat
(module
  (memory (export "memory") 2)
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

In the manifest, use `"params": [{ "id": "drive", "name": "Drive", "min": 1, "max": 20, "default": 4, "primary": true }]`.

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

Install the target once with `rustup target add wasm32-unknown-unknown`. Build the effect with `cargo build --release --target wasm32-unknown-unknown`.

Copy `target/wasm32-unknown-unknown/release/tremolo.wasm` into the extension folder. Set `"file": "tremolo.wasm"` in the manifest and add these settings.

```json
"params": [
  { "id": "rate", "name": "Rate", "min": 0.5, "max": 12, "default": 5, "unit": "Hz", "primary": true },
  { "id": "depth", "name": "Depth", "min": 0, "max": 1, "default": 0.6, "primary": true }
]
```

The buffer must hold `max_block` samples. Ditto currently prepares effects with a `max_block` of 16384, so size static buffers for that, or allocate in `ditto_prepare`.

## Tips

- Clear all state in `ditto_prepare` because the sample rate may have changed.
- Smooth settings that cause clicks when they jump (gain, cutoff) over a few milliseconds instead of applying them instantly.
- Turn on **Hear myself** to listen as you work. If you test with your current preset, mute your mic in the call first or everyone will hear the changes.
- An effect only processes your voice. To play sounds, use a [module](modules.md) with the Library.
