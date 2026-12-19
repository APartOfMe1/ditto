//! Effects made in the Effect Builder: a chain of existing effects ("blocks"),
//! each with its own wet/dry, LFO and envelope modulators, and chosen
//! parameters shown as knobs. Saved as JSON in `<data>/effects/` and
//! registered like any built-in, so presets and the UI treat them the same.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use ditto_engine::{Effect, EffectRegistry, ParamSpec, Params};
use serde::{Deserialize, Serialize};
use ditto_strings::tr;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Block {
    pub effect: String,
    pub params: BTreeMap<String, f32>,
    /// 1 = only the block's output, 0 = only its input.
    pub wet: f32,
    pub enabled: bool,
}

impl Default for Block {
    fn default() -> Self {
        Self { effect: String::new(), params: BTreeMap::new(), wet: 1.0, enabled: true }
    }
}

/// A block parameter shown as a knob on the finished effect.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Knob {
    pub block: usize,
    pub param: String,
    /// Label on the effect (defaults to the parameter's name).
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ModKind {
    #[default]
    Lfo,
    /// Follows how loud you are.
    Envelope,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Modulator {
    pub kind: ModKind,
    /// LFO speed in Hz, or envelope release in ms.
    pub rate: f32,
    pub block: usize,
    pub param: String,
    /// How far the parameter moves, in its own units (+/-).
    pub depth: f32,
}

impl Default for Modulator {
    fn default() -> Self {
        Self { kind: ModKind::Lfo, rate: 0.5, block: 0, param: String::new(), depth: 0.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CompositeDef {
    /// `user.<slug>`.
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub author: String,
    pub version: u32,
    pub blocks: Vec<Block>,
    pub knobs: Vec<Knob>,
    pub mods: Vec<Modulator>,
}

pub fn slug(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() {
        "effect".into()
    } else {
        s
    }
}

struct Target {
    block: usize,
    index: usize,
    base: f32,
    min: f32,
    max: f32,
}

pub struct Composite {
    id: String,
    name: String,
    params: Arc<Params>,
    blocks: Vec<Box<dyn Effect>>,
    wet: Vec<f32>,
    enabled: Vec<bool>,
    /// Knob i drives this block parameter.
    knobs: Vec<(usize, usize)>,
    mods: Vec<(ModKind, f32, Target, f32)>, // kind, rate, target, depth
    phase: Vec<f32>,
    env: f32,
    sr: f32,
    dry: Vec<f32>,
}

impl Composite {
    pub fn build(def: &CompositeDef, reg: &EffectRegistry) -> Result<Self> {
        let mut blocks = Vec::new();
        for b in &def.blocks {
            let fx = reg.create(&b.effect).ok_or_else(|| anyhow!(tr!("extensions.effect_effect_is_not_installed", effect = b.effect)))?;
            for (k, v) in &b.params {
                fx.params().set_by_id(k, *v);
            }
            blocks.push(fx);
        }
        let mut specs = Vec::new();
        let mut knobs = Vec::new();
        for k in &def.knobs {
            let fx = blocks.get(k.block).ok_or_else(|| anyhow!(tr!("extensions.knob_points_at_missing_block")))?;
            let idx = fx.params().index_of(&k.param).ok_or_else(|| anyhow!(tr!("extensions.value_has_no_parameter_param", value = fx.name(), param = k.param)))?;
            let mut spec: ParamSpec = fx.params().specs()[idx].clone();
            spec.id = format!("k{}_{}", knobs.len(), k.param);
            if !k.name.trim().is_empty() {
                spec.name = k.name.trim().to_string();
            }
            spec.default = fx.params().get(idx);
            spec.primary = knobs.len() < 2;
            specs.push(spec);
            knobs.push((k.block, idx));
        }
        let mut mods = Vec::new();
        for m in &def.mods {
            let Some(fx) = blocks.get(m.block) else { continue };
            let Some(idx) = fx.params().index_of(&m.param) else { continue };
            let spec = &fx.params().specs()[idx];
            mods.push((m.kind, m.rate, Target { block: m.block, index: idx, base: fx.params().get(idx), min: spec.min, max: spec.max }, m.depth));
        }
        let n = mods.len();
        Ok(Self {
            id: def.id.clone(),
            name: def.name.clone(),
            params: Params::new(specs),
            wet: def.blocks.iter().map(|b| b.wet.clamp(0.0, 1.0)).collect(),
            enabled: def.blocks.iter().map(|b| b.enabled).collect(),
            blocks,
            knobs,
            mods,
            phase: vec![0.0; n],
            env: 0.0,
            sr: 48_000.0,
            dry: Vec::new(),
        })
    }
}

impl Effect for Composite {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn params(&self) -> &Arc<Params> {
        &self.params
    }
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.sr = sample_rate;
        self.dry = vec![0.0; max_block];
        for b in &mut self.blocks {
            b.prepare(sample_rate, max_block);
        }
    }
    fn process(&mut self, buf: &mut [f32]) {
        let n = buf.len();
        // Knobs set their block parameters; modulators move around them.
        for (k, &(b, idx)) in self.knobs.iter().enumerate() {
            self.blocks[b].params().set(idx, self.params.get(k));
        }
        let level = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let secs = n as f32 / self.sr;
        for (i, (kind, rate, t, depth)) in self.mods.iter().enumerate() {
            let base = self.knobs.iter().enumerate().find(|(_, (b, idx))| *b == t.block && *idx == t.index).map_or(t.base, |(k, _)| self.params.get(k));
            let m = match kind {
                ModKind::Lfo => {
                    self.phase[i] = (self.phase[i] + rate * secs) % 1.0;
                    (self.phase[i] * std::f32::consts::TAU).sin()
                }
                ModKind::Envelope => {
                    let rel = (-secs / (rate.max(5.0) * 0.001)).exp();
                    self.env = if level > self.env { level } else { self.env * rel };
                    (self.env * 4.0).min(1.0)
                }
            };
            self.blocks[t.block].params().set(t.index, (base + depth * m).clamp(t.min, t.max));
        }
        for (i, b) in self.blocks.iter_mut().enumerate() {
            if !self.enabled[i] {
                continue;
            }
            let wet = self.wet[i];
            if wet >= 0.999 {
                b.process(buf);
            } else {
                let dry = &mut self.dry[..n];
                dry.copy_from_slice(buf);
                b.process(buf);
                for (s, d) in buf.iter_mut().zip(dry.iter()) {
                    *s = *s * wet + d * (1.0 - wet);
                }
            }
        }
    }
    fn latency_samples(&self) -> usize {
        self.blocks.iter().zip(&self.enabled).filter(|(_, e)| **e).map(|(b, _)| b.latency_samples()).sum()
    }
    fn reset(&mut self) {
        for b in &mut self.blocks {
            b.reset();
        }
    }
}

/// Checks a definition against the registry (missing blocks, self-reference).
pub fn validate(def: &CompositeDef, reg: &EffectRegistry) -> Result<()> {
    if def.name.trim().is_empty() {
        bail!(tr!("extensions.give_effect_name"));
    }
    if def.blocks.is_empty() {
        bail!(tr!("extensions.add_at_least_one_block"));
    }
    for b in &def.blocks {
        if b.effect == def.id {
            bail!(tr!("extensions.effect_cant_contain_itself"));
        }
    }
    Composite::build(def, reg).map(|_| ())
}

/// Registers `def`. The factory keeps a copy of the registry so blocks can be
/// built later from the audio-safe host thread.
pub fn register(def: &CompositeDef, reg: &mut EffectRegistry) -> Result<()> {
    validate(def, reg)?;
    let snapshot = reg.clone();
    let d = def.clone();
    let category = if def.category.trim().is_empty() { "My effects".to_string() } else { def.category.clone() };
    let author = if def.author.trim().is_empty() { "you".to_string() } else { def.author.clone() };
    let factory: ditto_engine::EffectFactory = Arc::new(move || -> Box<dyn Effect> { Box::new(Composite::build(&d, &snapshot).expect("validated composite")) });
    reg.register(&category, &def.description, &author, factory);
    Ok(())
}

/// Loads every definition in `dir`, registering in dependency order.
/// Returns the definitions and any that failed (id, reason).
pub fn load_all(dir: &Path, reg: &mut EffectRegistry) -> (Vec<CompositeDef>, Vec<(String, String)>) {
    let mut defs: Vec<CompositeDef> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("json") {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    if let Ok(d) = serde_json::from_str::<CompositeDef>(&text) {
                        defs.push(d);
                    }
                }
            }
        }
    }
    defs.sort_by(|a, b| a.name.cmp(&b.name));
    // Effects built from other user effects need those registered first.
    let mut pending: Vec<CompositeDef> = defs.clone();
    let mut errors = Vec::new();
    loop {
        let before = pending.len();
        let mut next = Vec::new();
        for d in pending {
            match register(&d, reg) {
                Ok(()) => {}
                Err(e) => next.push((d, e.to_string())),
            }
        }
        if next.len() == before || next.is_empty() {
            errors.extend(next.into_iter().map(|(d, e)| (d.id, e)));
            break;
        }
        pending = next.into_iter().map(|(d, _)| d).collect();
    }
    (defs, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> EffectRegistry {
        let mut r = EffectRegistry::new();
        ditto_effects::register_builtin(&mut r);
        r
    }

    fn cave() -> CompositeDef {
        let mut pitch = Block { effect: "core.pitch".into(), ..Default::default() };
        pitch.params.insert("semitones".into(), -7.0);
        let echo = Block { effect: "core.echo".into(), wet: 0.6, ..Default::default() };
        CompositeDef {
            id: "user.cave-demon".into(),
            name: "Cave Demon".into(),
            blocks: vec![pitch, echo, Block { effect: "core.reverb".into(), ..Default::default() }],
            knobs: vec![Knob { block: 0, param: "semitones".into(), name: "Depth".into() }],
            mods: vec![Modulator { kind: ModKind::Lfo, rate: 0.3, block: 0, param: "semitones".into(), depth: 0.5 }],
            ..Default::default()
        }
    }

    #[test]
    fn builds_registers_and_processes() {
        let mut r = reg();
        register(&cave(), &mut r).unwrap();
        let info = r.info("user.cave-demon").unwrap();
        assert_eq!(info.category, "My effects");
        assert_eq!(info.params.len(), 1);
        assert_eq!(info.params[0].name, "Depth");
        assert_eq!(info.params[0].default, -7.0);
        let mut fx = r.create("user.cave-demon").unwrap();
        fx.prepare(48_000.0, 1024);
        let mut x: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        for c in x.chunks_mut(480) {
            fx.process(c);
        }
        assert!(x.iter().all(|s| s.is_finite()));
        assert!(fx.latency_samples() > 0);
    }

    #[test]
    fn rejects_bad_definitions() {
        let r = reg();
        let mut d = cave();
        d.blocks[1].effect = "nope.effect".into();
        assert!(validate(&d, &r).is_err());
        let mut d = cave();
        d.blocks.push(Block { effect: d.id.clone(), ..Default::default() });
        assert!(validate(&d, &r).is_err());
        let mut d = cave();
        d.knobs[0].param = "missing".into();
        assert!(validate(&d, &r).is_err());
    }

    #[test]
    fn loads_nested_effects_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let inner = cave();
        let outer = CompositeDef { id: "user.a-outer".into(), name: "A outer".into(), blocks: vec![Block { effect: inner.id.clone(), ..Default::default() }], ..Default::default() };
        std::fs::write(dir.path().join("a.json"), serde_json::to_string(&outer).unwrap()).unwrap();
        std::fs::write(dir.path().join("b.json"), serde_json::to_string(&inner).unwrap()).unwrap();
        let mut r = reg();
        let (defs, errors) = load_all(dir.path(), &mut r);
        assert_eq!(defs.len(), 2);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(r.create("user.a-outer").is_some());
    }
}
