//! Presets: a named effect chain stored as JSON. The live chain is a
//! [`WorkingChain`] whose parameter stores are shared with the audio thread.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Result};
use ditto_engine::chain::Slot;
use ditto_engine::{Chain, EffectRegistry, Params};
use serde::{Deserialize, Serialize};
use ditto_strings::tr;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EffectRef {
    pub effect: String,
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
}

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub chain: Vec<EffectRef>,
}

/// One live slot: the effect's own parameter store, shared with the audio thread.
pub struct WorkingSlot {
    pub uid: u64,
    pub effect: String,
    pub params: Arc<Params>,
    pub enabled: Arc<AtomicBool>,
}

/// The chain being edited and heard right now.
pub struct WorkingChain {
    pub preset_id: String,
    pub slots: Vec<WorkingSlot>,
    pub bypass: Arc<AtomicBool>,
    next_uid: u64,
}

impl WorkingChain {
    pub fn new(bypass: bool) -> Self {
        Self { preset_id: String::new(), slots: Vec::new(), bypass: Arc::new(AtomicBool::new(bypass)), next_uid: 1 }
    }

    /// Builds a fresh audio chain matching this working chain. Fresh effect
    /// instances get the current parameter values, and the working slots
    /// switch to the new instances' stores so UI edits keep reaching audio.
    pub fn build(&mut self, reg: &EffectRegistry) -> Chain {
        let mut slots = Vec::new();
        for ws in &mut self.slots {
            let Some(fx) = reg.create(&ws.effect) else { continue };
            for (id, v) in ws.params.values() {
                fx.params().set_by_id(&id, v);
            }
            ws.params = fx.params().clone();
            slots.push(Slot { effect: fx, enabled: ws.enabled.clone() });
        }
        Chain::from_slots(slots, self.bypass.clone())
    }

    /// Replaces the slots with a preset's chain. Unknown effects are skipped
    /// (their ids are returned so the UI can say an extension is missing).
    pub fn load(&mut self, preset: &Preset, reg: &EffectRegistry) -> Vec<String> {
        let mut missing = Vec::new();
        self.slots.clear();
        for r in &preset.chain {
            let Some(fx) = reg.create(&r.effect) else {
                missing.push(r.effect.clone());
                continue;
            };
            for (id, v) in &r.params {
                fx.params().set_by_id(id, *v);
            }
            let uid = self.uid();
            self.slots.push(WorkingSlot { uid, effect: r.effect.clone(), params: fx.params().clone(), enabled: Arc::new(AtomicBool::new(r.enabled)) });
        }
        self.preset_id = preset.id.clone();
        missing
    }

    pub fn to_refs(&self, reg: &EffectRegistry) -> Vec<EffectRef> {
        self.slots
            .iter()
            .map(|s| EffectRef {
                effect: s.effect.clone(),
                version: reg.info(&s.effect).map(|i| i.version).unwrap_or(1),
                enabled: s.enabled.load(Ordering::Relaxed),
                params: s.params.values().into_iter().collect(),
            })
            .collect()
    }

    pub fn add(&mut self, effect: &str, index: Option<usize>, reg: &EffectRegistry) -> Result<u64> {
        let Some(fx) = reg.create(effect) else { bail!(tr!("voice.unknown_effect_effect", effect = effect)) };
        let uid = self.uid();
        let slot = WorkingSlot { uid, effect: effect.into(), params: fx.params().clone(), enabled: Arc::new(AtomicBool::new(true)) };
        let i = index.unwrap_or(self.slots.len()).min(self.slots.len());
        self.slots.insert(i, slot);
        Ok(uid)
    }

    pub fn remove(&mut self, uid: u64) -> bool {
        let before = self.slots.len();
        self.slots.retain(|s| s.uid != uid);
        before != self.slots.len()
    }

    pub fn move_to(&mut self, uid: u64, index: usize) -> bool {
        let Some(i) = self.slots.iter().position(|s| s.uid == uid) else { return false };
        let s = self.slots.remove(i);
        let j = index.min(self.slots.len());
        self.slots.insert(j, s);
        true
    }

    pub fn slot(&self, uid: u64) -> Option<&WorkingSlot> {
        self.slots.iter().find(|s| s.uid == uid)
    }

    fn uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }
}

pub fn slugify(name: &str) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() {
        "preset".into()
    } else {
        s
    }
}

pub fn load_dir(dir: &Path) -> Vec<Preset> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "json") {
                if let Ok(p) = std::fs::read_to_string(e.path()).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str::<Preset>(&t)?)) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by_key(|p| builtin_order(&p.id).unwrap_or(usize::MAX));
    out
}

pub fn save(dir: &Path, p: &Preset) -> Result<()> {
    crate::storage::save_json(&dir.join(format!("{}.json", p.id)), p)
}

fn builtin_order(id: &str) -> Option<usize> {
    builtin().iter().position(|p| p.id == id)
}

fn fx(effect: &str, params: &[(&str, f32)]) -> EffectRef {
    EffectRef { effect: effect.into(), version: 1, enabled: true, params: params.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
}

fn preset(id: &str, name: &str, tags: &[&str], chain: Vec<EffectRef>) -> Preset {
    Preset { id: id.into(), name: name.into(), tags: tags.iter().map(|s| s.to_string()).collect(), favorite: false, chain }
}

/// Presets written to the presets folder on first run.
pub fn builtin() -> Vec<Preset> {
    let gate = || fx("core.gate", &[]);
    vec![
        preset("clean", "Clean", &["Utility"], vec![gate()]),
        preset(
            "radio-pilot",
            "Radio Pilot",
            &["Character"],
            vec![gate(), fx("core.pitch", &[("semitones", -1.0)]), fx("core.radio_eq", &[]), fx("core.drive", &[("drive", 0.3), ("mix", 0.5)])],
        ),
        preset("deep", "Deep", &["Character"], vec![gate(), fx("core.pitch", &[("semitones", -5.0)])]),
        preset("chipmunk", "Chipmunk", &["Character"], vec![gate(), fx("core.pitch", &[("semitones", 7.0)])]),
        preset(
            "demon",
            "Demon",
            &["Character"],
            vec![gate(), fx("core.pitch", &[("semitones", -9.0)]), fx("core.drive", &[("drive", 0.55)]), fx("core.reverb", &[("size", 0.8), ("mix", 0.25)])],
        ),
        preset("robot", "Robot", &["Character"], vec![gate(), fx("core.robot", &[("freq", 90.0)]), fx("core.crusher", &[("bits", 10.0), ("downsample", 1.0), ("mix", 0.4)])]),
        preset(
            "megaphone",
            "Megaphone",
            &["Character"],
            vec![gate(), fx("core.radio_eq", &[("low_cut", 800.0), ("high_cut", 3_000.0), ("output", 6.0)]), fx("core.drive", &[("drive", 0.7), ("mix", 0.8)])],
        ),
        preset(
            "bad-connection",
            "Bad Connection",
            &["Character"],
            vec![gate(), fx("core.crusher", &[("bits", 6.0), ("downsample", 6.0)]), fx("core.radio_eq", &[("low_cut", 300.0), ("high_cut", 3_400.0)])],
        ),
        preset("cathedral", "Cathedral", &["Spaces"], vec![gate(), fx("core.reverb", &[("size", 0.95), ("damping", 0.3), ("mix", 0.5)])]),
        preset("echo-chamber", "Echo Chamber", &["Spaces"], vec![gate(), fx("core.echo", &[("time", 260.0), ("feedback", 0.5), ("mix", 0.45)])]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> EffectRegistry {
        let mut r = EffectRegistry::new();
        ditto_effects::register_builtin(&mut r);
        r
    }

    #[test]
    fn builtins_only_use_registered_effects() {
        let r = reg();
        for p in builtin() {
            let mut w = WorkingChain::new(false);
            assert!(w.load(&p, &r).is_empty(), "{} uses a missing effect", p.id);
            for e in &p.chain {
                let info = r.info(&e.effect).unwrap();
                for k in e.params.keys() {
                    assert!(info.params.iter().any(|s| &s.id == k), "{}: {} has no param {k}", p.id, e.effect);
                }
            }
        }
    }

    #[test]
    fn load_edit_build_round_trip() {
        let r = reg();
        let p = builtin().into_iter().find(|p| p.id == "deep").unwrap();
        let mut w = WorkingChain::new(false);
        w.load(&p, &r);
        let pitch_uid = w.slots[1].uid;
        w.slot(pitch_uid).unwrap().params.set_by_id("semitones", -7.0);
        let chain = w.build(&r);
        assert_eq!(chain.slots().len(), 2);
        // After build the working slot points at the new instance's params.
        assert!(Arc::ptr_eq(&w.slots[1].params, chain.slots()[1].effect.params()));
        assert_eq!(w.slots[1].params.get_by_id("semitones"), Some(-7.0));

        let echo = w.add("core.echo", Some(0), &r).unwrap();
        assert!(w.move_to(echo, 5));
        assert_eq!(w.slots.last().unwrap().effect, "core.echo");
        assert!(w.remove(echo));
        let refs = w.to_refs(&r);
        assert_eq!(refs[1].params["semitones"], -7.0);
    }

    #[test]
    fn missing_effects_are_reported() {
        let r = reg();
        let p = preset("x", "X", &[], vec![fx("ext.nope", &[]), fx("core.gain", &[])]);
        let mut w = WorkingChain::new(false);
        assert_eq!(w.load(&p, &r), vec!["ext.nope".to_string()]);
        assert_eq!(w.slots.len(), 1);
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Radio Pilot!"), "radio-pilot");
        assert_eq!(slugify("  "), "preset");
    }
}
