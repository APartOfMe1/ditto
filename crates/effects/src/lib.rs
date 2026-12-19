//! Built-in effects. Each one implements [`ditto_engine::Effect`] and
//! describes its parameters declaratively; [`register_builtin`] adds them
//! all to a registry, exactly as an extension would add its own.

pub mod basic;
pub mod more;
pub mod pitch;

use std::sync::Arc;

use ditto_engine::{EffectInfo, EffectRegistry, ParamKind};
use ditto_strings::lookup;

pub use basic::*;
pub use more::*;
pub use pitch::PitchShift;

pub fn register_builtin(reg: &mut EffectRegistry) {
    let a = "built-in";
    reg.register("Input", "Closes the mic below a threshold so keyboard and fan noise never get through.", a, Arc::new(|| Box::new(NoiseGate::default())));
    reg.register("Utility", "Turns the level up or down.", a, Arc::new(|| Box::new(Gain::default())));
    reg.register("Voice", "Moves your voice up or down without changing speed.", a, Arc::new(|| Box::new(PitchShift::new())));
    reg.register("Tone", "Low-pass, high-pass or band-pass filter.", a, Arc::new(|| Box::new(Filter::default())));
    reg.register("Tone", "Cuts lows and highs for a radio or headset sound.", a, Arc::new(|| Box::new(RadioEq::default())));
    reg.register("Tone", "Soft saturation up to full distortion.", a, Arc::new(|| Box::new(Drive::default())));
    reg.register("Time", "Repeats what you say.", a, Arc::new(|| Box::new(Echo::default())));
    reg.register("Character", "Ring modulator: metallic robot voices.", a, Arc::new(|| Box::new(Robot::default())));
    reg.register("Character", "Fewer bits and a lower sample rate for a lo-fi, broken-connection sound.", a, Arc::new(|| Box::new(Crusher::default())));
    reg.register("Space", "Room, hall and cave reverb.", a, Arc::new(|| Box::new(Reverb::default())));
    reg.register("Input", "Removes keyboard clatter, fans and background noise (RNNoise).", a, Arc::new(|| Box::new(Denoise::default())));
    reg.register("Dynamics", "Evens out loud and quiet parts so you sound steady.", a, Arc::new(|| Box::new(Compressor::default())));
    reg.register("Dynamics", "Stops anything from going over the ceiling, so you never clip.", a, Arc::new(|| Box::new(Limiter::default())));
    reg.register("Tone", "Bass, middle and treble.", a, Arc::new(|| Box::new(Eq3::default())));
    reg.register("Modulation", "Thickens your voice into several voices.", a, Arc::new(|| Box::new(Chorus::default())));
    reg.register("Modulation", "Jet-plane sweep.", a, Arc::new(|| Box::new(Flanger::default())));
    reg.register("Modulation", "Swirling, spacey sweep.", a, Arc::new(|| Box::new(Phaser::default())));
    reg.register("Modulation", "Pulses the volume up and down.", a, Arc::new(|| Box::new(Tremolo::default())));
    reg.register("Voice", "Adds two pitch-shifted voices under yours, like a choir.", a, Arc::new(|| Box::new(Harmonizer::default())));
    reg.register("Character", "Turns your voice into a whisper.", a, Arc::new(|| Box::new(Whisper::default())));
    reg.register("Performance", "While Hold is on, repeats the last slice of what you said. Bind Hold to a key.", a, Arc::new(|| Box::new(Stutter::default())));
    reg.register("Performance", "While Hold is on, sustains the current sound forever.", a, Arc::new(|| Box::new(Freeze::default())));
    reg.register("Tone", "A filter that opens as you get louder (auto-wah).", a, Arc::new(|| Box::new(EnvFilter::default())));
    reg.register("Character", "Clean when you talk, distorted when you shout.", a, Arc::new(|| Box::new(ShoutDrive::default())));
    reg.retext(|info| {
        if info.author == a {
            retext(info);
        }
    });
}

/// Key-safe form of an id or English name: "Low-pass" -> "low_pass".
pub fn text_key(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// Built-in effects are named in the app's text file (the "effects" group),
/// so they can be reworded along with everything else. The English in the
/// code above is only the fallback.
fn retext(info: &mut EffectInfo) {
    let id = text_key(info.id.trim_start_matches("core."));
    if let Some(s) = lookup(&format!("effects.{id}")) {
        info.name = s;
    }
    if let Some(s) = lookup(&format!("effects.{id}_about")) {
        info.description = s;
    }
    if let Some(s) = lookup(&format!("effects.category_{}", text_key(&info.category))) {
        info.category = s;
    }
    for p in &mut info.params {
        let pk = format!("effects.{id}_{}", text_key(&p.id));
        if let Some(s) = lookup(&pk) {
            p.name = s;
        }
        if let ParamKind::Enum { options } = &mut p.kind {
            for o in options.iter_mut() {
                if let Some(s) = lookup(&format!("{pk}_{}", text_key(o))) {
                    *o = s;
                }
            }
        }
    }
}
