//! The host: owns settings, presets, the effect registry, modules and the
//! audio engine, and exposes everything the UI needs as plain methods.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use ditto_engine::graph::prepared_chain;
use ditto_engine::io::{self, EngineConfig, RunningEngine, SinkConfig, SinkRole};
use ditto_engine::stats::{EngineStats, SinkStats};
use ditto_engine::{Bus, BusControl, BusState, EffectInfo, EffectRegistry, Graph, GraphCmd, GraphHandle, Node, ParamSpec};
use serde::Serialize;
use serde_json::{json, Value};

use crate::composite::{self, CompositeDef};
use crate::extensions::Extensions;
use crate::hotkeys::{self, HotkeyEvent};
use crate::module::{ActionInfo, HostRequest, Module, ModuleCtx, PREVIEW_BUS};
use crate::presets::{self, Preset, WorkingChain};
use crate::settings::{AudioSettings, Binding, Settings};
use crate::storage::{load_json, save_json, DataDir};

// ---------------------------------------------------------------- engine thread

struct SinkInfo {
    role: SinkRole,
    device: String,
    sample_rate: u32,
    stats: Arc<SinkStats>,
}

struct EngineInfo {
    input: String,
    sample_rate: u32,
    stats: Arc<EngineStats>,
    sinks: Vec<SinkInfo>,
    warnings: Vec<String>,
    backend: io::BackendInfo,
}

enum EngineMsg {
    Start(AudioSettings, Box<Graph>, Sender<Result<EngineInfo>>),
    Stop(Sender<()>),
}

/// cpal streams can't move between threads, so one thread owns the engine.
fn spawn_engine_thread() -> Sender<EngineMsg> {
    let (tx, rx) = channel::<EngineMsg>();
    std::thread::Builder::new()
        .name("ditto-engine".into())
        .spawn(move || {
            let mut _running: Option<RunningEngine> = None;
            for msg in rx {
                match msg {
                    EngineMsg::Start(audio, graph, reply) => {
                        _running = None;
                        let r = start_engine(&audio, *graph).map(|(eng, warnings)| {
                            let info = EngineInfo {
                                input: eng.input_name.clone(),
                                sample_rate: eng.sample_rate,
                                stats: eng.stats.clone(),
                                sinks: eng
                                    .sinks
                                    .iter()
                                    .map(|s| SinkInfo { role: s.role, device: s.device_name.clone(), sample_rate: s.sample_rate, stats: s.stats.clone() })
                                    .collect(),
                                warnings,
                                backend: eng.backend.clone(),
                            };
                            _running = Some(eng);
                            info
                        });
                        let _ = reply.send(r);
                    }
                    EngineMsg::Stop(reply) => {
                        _running = None;
                        let _ = reply.send(());
                    }
                }
            }
        })
        .expect("spawn engine thread");
    tx
}

fn start_engine(audio: &AudioSettings, graph: Graph) -> Result<(RunningEngine, Vec<String>)> {
    let host = io::host();
    let mut warnings = Vec::new();
    let input = match &audio.input {
        Some(q) => io::find_device(&host, q, true).or_else(|e| {
            warnings.push(format!("{e}; using the default mic"));
            io::default_device(&host, true)
        })?,
        None => io::default_device(&host, true)?,
    };
    let mut sinks = Vec::new();
    let send_q = audio.send.clone().unwrap_or_else(|| "CABLE Input".into());
    let mut send_name = None;
    match io::find_device(&host, &send_q, false) {
        Ok(d) => {
            send_name = d.name().ok();
            sinks.push(SinkConfig { device: d, role: SinkRole::Mic });
        }
        Err(_) if audio.send.is_none() => warnings.push("VB-Audio Cable not found: others won't hear you. Install it from vb-audio.com/Cable.".into()),
        Err(e) => warnings.push(format!("{e}")),
    }
    if audio.monitor_enabled {
        let mon = match &audio.monitor {
            Some(q) => io::find_device(&host, q, false),
            None => io::default_device(&host, false),
        };
        match mon {
            Ok(d) if d.name().ok() != send_name => sinks.push(SinkConfig { device: d, role: SinkRole::Ear }),
            Ok(_) => warnings.push(tr!("app.monitor_same_as_output")),
            Err(e) => warnings.push(format!("monitor: {e}")),
        }
    }
    let eng = RunningEngine::start(EngineConfig { input, sinks, buffer_frames: audio.buffer_frames, test_tone_hz: None, low_latency: audio.low_latency, exclusive_mic: audio.exclusive_mic }, graph)?;
    Ok((eng, warnings))
}

use cpal::traits::DeviceTrait;
use ditto_strings::tr;

// ---------------------------------------------------------------- views for the UI

#[derive(Serialize)]
pub struct ParamView {
    #[serde(flatten)]
    pub spec: ParamSpec,
    pub value: f32,
}

#[derive(Serialize)]
pub struct SlotView {
    pub uid: u64,
    pub effect: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub author: String,
    pub version: u32,
    pub enabled: bool,
    pub latency_ms: f32,
    pub params: Vec<ParamView>,
}

#[derive(Serialize)]
pub struct BusView {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub state: BusState,
}

#[derive(Serialize, Default)]
pub struct EngineView {
    pub running: bool,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub input: String,
    pub send: Option<String>,
    pub monitor: Option<String>,
    pub sample_rate: u32,
    pub backend: io::BackendInfo,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub settings: Settings,
    pub presets: Vec<Preset>,
    pub active_preset: String,
    pub dirty: bool,
    /// An unsaved builder effect is on the live voice instead of the chain.
    pub previewing: bool,
    pub bypass: bool,
    pub muted: bool,
    /// Mute all: nothing goes to the mic or your ears.
    pub silenced: bool,
    pub chain: Vec<SlotView>,
    pub effects: Vec<EffectInfo>,
    pub buses: Vec<BusView>,
    pub actions: Vec<ActionInfo>,
    pub modules: Vec<ModuleView>,
    pub engine: EngineView,
    pub data_dir: String,
}

#[derive(Serialize)]
pub struct ModuleView {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Default)]
pub struct Meters {
    pub input: f32,
    pub mic: f32,
    pub ear: f32,
    pub buses: BTreeMap<String, f32>,
    pub latency_ms: BTreeMap<String, f32>,
    pub underruns: u64,
    pub chain_latency_ms: f32,
    /// Ditto's share of the whole CPU, in percent (None until measured).
    pub cpu_percent: Option<f32>,
}

// ---------------------------------------------------------------- host

fn build_registry(ext: &mut Extensions, effects_dir: &std::path::Path) -> (EffectRegistry, Vec<CompositeDef>, Vec<(String, String)>) {
    let mut reg = EffectRegistry::new();
    ditto_effects::register_builtin(&mut reg);
    let mut errors = ext.register_effects(&mut reg);
    let (defs, e) = composite::load_all(effects_dir, &mut reg);
    errors.extend(e);
    (reg, defs, errors)
}

/// Themes that ship with Ditto (the default "studio" look is the base CSS).
pub const BUILTIN_THEMES: &[(&str, &str)] = &[
    ("midnight", include_str!("../themes/midnight.css")),
    ("dusk", include_str!("../themes/dusk.css")),
    ("oled", include_str!("../themes/oled.css")),
    ("phosphor", include_str!("../themes/phosphor.css")),
    ("paper", include_str!("../themes/paper.css")),
];

/// Silences the live voice while push-to-mute is held or toggled.
struct MuteNode(Arc<AtomicBool>);
impl Node for MuteNode {
    fn voice_open(&self) -> bool {
        !self.0.load(Ordering::Relaxed)
    }
}

pub struct Host {
    pub data: DataDir,
    pub settings: Settings,
    pub registry: EffectRegistry,
    pub presets: Vec<Preset>,
    pub working: WorkingChain,
    dirty: bool,
    previewing: bool,
    modules: Vec<Box<dyn Module>>,
    engine_tx: Sender<EngineMsg>,
    engine: Option<EngineInfo>,
    engine_error: Option<String>,
    graph: Option<Arc<GraphHandle>>,
    buses: Vec<Arc<BusControl>>,
    muted: Arc<AtomicBool>,
    silenced: Arc<AtomicBool>,
    duck: Arc<ditto_engine::DuckControl>,
    events: Vec<(String, Value)>,
    hotkeys_started: bool,
    pub extensions: Extensions,
    pub composites: Vec<CompositeDef>,
    /// (extension or effect id, reason) from the last reload.
    pub load_errors: Vec<(String, String)>,
    effects_stamp: Option<std::time::SystemTime>,
    ticks: u64,
    cpu: crate::cpu::CpuMeter,
    hotkey_tx: Option<Sender<HotkeyEvent>>,
    midi: Option<crate::midi::MidiConnection>,
    pub midi_error: Option<String>,
    midi_learn: bool,
    /// CC bindings act like buttons: pressed above half-way.
    cc_down: BTreeMap<String, bool>,
    settings_dirty: bool,
}

fn dir_stamp(dir: &std::path::Path) -> Option<std::time::SystemTime> {
    let mut best = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                best = Some(best.map_or(t, |b| b.max(t)));
            }
        }
    }
    best
}

const CORE_BUSES: &[(&str, &str, f32, bool, bool)] = &[("voice", "Voice", 0.0, true, false)];

impl Host {
    pub fn new(data: DataDir) -> Result<Self> {
        let settings: Settings = load_json(&data.path("settings.json"));
        let mut extensions = Extensions::open(data.path("extensions"));
        let (registry, composites, load_errors) = build_registry(&mut extensions, &data.path("effects"));

        let preset_dir = data.path("presets");
        let mut list = presets::load_dir(&preset_dir);
        if list.is_empty() {
            for p in presets::builtin() {
                presets::save(&preset_dir, &p)?;
            }
            list = presets::load_dir(&preset_dir);
        }
        let mut working = WorkingChain::new(settings.bypass);
        let active = list.iter().find(|p| p.id == settings.active_preset).or(list.first()).cloned();
        if let Some(p) = &active {
            working.load(p, &registry);
        }

        let duck = ditto_engine::DuckControl::new(&settings.ducking);
        Ok(Self {
            settings,
            registry,
            presets: list,
            working,
            dirty: false,
            previewing: false,
            modules: Vec::new(),
            engine_tx: spawn_engine_thread(),
            engine: None,
            engine_error: None,
            graph: None,
            buses: Vec::new(),
            muted: Arc::new(AtomicBool::new(false)),
            silenced: Arc::new(AtomicBool::new(false)),
            duck,
            events: Vec::new(),
            hotkeys_started: false,
            effects_stamp: dir_stamp(&data.path("effects")),
            data,
            extensions,
            composites,
            load_errors,
            ticks: 0,
            cpu: crate::cpu::CpuMeter::new(),
            hotkey_tx: None,
            midi: None,
            midi_error: None,
            midi_learn: false,
            cc_down: BTreeMap::new(),
            settings_dirty: false,
        })
    }

    /// Rebuilds the effect registry (built-ins, extensions, builder effects)
    /// and re-sends the chain, so edits apply without a restart.
    pub fn reload_effects(&mut self) {
        self.extensions.scan();
        let (registry, composites, errors) = build_registry(&mut self.extensions, &self.data.path("effects"));
        self.registry = registry;
        self.composites = composites;
        self.load_errors = errors;
        self.effects_stamp = dir_stamp(&self.data.path("effects"));
        self.push_chain();
        self.events.push(("extensions:changed".into(), Value::Null));
        self.events.push(("state:changed".into(), Value::Null));
    }

    // ------------------------------------------------ effect builder

    pub fn save_composite(&mut self, mut def: CompositeDef) -> Result<String> {
        if def.id.is_empty() || !def.id.starts_with("user.") {
            def.id = format!("user.{}", composite::slug(&def.name));
        }
        if self.registry.info(&def.id).is_some() && !self.composites.iter().any(|c| c.id == def.id) {
            bail!(tr!("app.effect_with_id_id_already", id = def.id));
        }
        def.version = def.version.max(1);
        // Validate against a registry without the old version of this effect.
        let mut reg = self.registry.clone();
        reg.unregister(&def.id);
        composite::validate(&def, &reg)?;
        crate::storage::save_json(&self.data.path("effects").join(format!("{}.json", def.id)), &def)?;
        self.reload_effects();
        Ok(def.id)
    }

    /// Lets you hear an unsaved builder effect on your live voice: alone
    /// (`solo`) or after the current preset. Nothing is saved; any other
    /// chain change, or `stop_preview`, puts the normal chain back.
    pub fn preview_composite(&mut self, mut def: CompositeDef, solo: bool) -> Result<()> {
        def.id = "preview.builder".into();
        if def.name.trim().is_empty() {
            def.name = "Preview".into();
        }
        let mut reg = self.registry.clone();
        reg.unregister(&def.id);
        composite::register(&def, &mut reg)?;
        let fx = reg.create(&def.id).ok_or_else(|| anyhow!(tr!("app.couldnt_build_preview")))?;
        let preview = ditto_engine::chain::Slot { effect: fx, enabled: Arc::new(AtomicBool::new(true)) };
        let chain = if solo {
            ditto_engine::Chain::from_slots(vec![preview], Arc::new(AtomicBool::new(false)))
        } else {
            let mut slots = self.working.build(&self.registry).into_slots();
            slots.push(preview);
            ditto_engine::Chain::from_slots(slots, Arc::new(AtomicBool::new(false)))
        };
        let sr = self.sample_rate() as f32;
        if let Some(g) = &self.graph {
            let _ = g.send(GraphCmd::SetChain(prepared_chain(chain, sr)));
        }
        self.previewing = true;
        Ok(())
    }

    pub fn stop_preview(&mut self) {
        if self.previewing {
            self.push_chain();
        }
    }

    pub fn delete_composite(&mut self, id: &str) -> Result<()> {
        if !id.starts_with("user.") || id.contains("..") {
            bail!(tr!("app.not_builder_effect"));
        }
        let used: Vec<&str> = self.composites.iter().filter(|c| c.blocks.iter().any(|b| b.effect == id)).map(|c| c.name.as_str()).collect();
        if !used.is_empty() {
            bail!(tr!("app.used_inside_value_remove_it", value = used.join(", ")));
        }
        std::fs::remove_file(self.data.path("effects").join(format!("{id}.json")))?;
        self.reload_effects();
        Ok(())
    }

    pub fn add_module(&mut self, m: Box<dyn Module>) {
        self.modules.push(m);
    }

    pub fn registry_mut(&mut self) -> &mut EffectRegistry {
        &mut self.registry
    }

    // ------------------------------------------------ engine

    fn bus_state(&self, id: &str, default: BusState) -> BusState {
        self.settings.buses.get(id).cloned().unwrap_or(default)
    }

    /// (Re)starts audio with the current devices, chain and module buses.
    pub fn restart_engine(&mut self) -> Result<()> {
        self.stop_engine();
        let mut buses_ctl = Vec::new();
        let mut buses = Vec::with_capacity(64);

        let (id, _, gain_db, to_mic, to_ear) = CORE_BUSES[0];
        let name = tr!("voice.bus_voice");
        let mut voice_state = self.bus_state(id, BusState { gain_db, mute: false, to_mic, to_ear, to_voc: false });
        if !self.settings.audio.monitor_enabled {
            voice_state.to_ear = false;
        }
        let voice = BusControl::new(id, &name, &voice_state);
        buses_ctl.push(voice.clone());

        let mute_ctl = BusControl::new("core.mute", "Mute", &BusState { gain_db: -60.0, mute: true, to_mic: false, to_ear: false, to_voc: false });
        buses.push(Bus { ctl: mute_ctl, node: Box::new(MuteNode(self.muted.clone())) });

        // One preview channel that every module's previews share.
        let preview_default = self.settings.buses.get("library.preview").cloned().unwrap_or(BusState { gain_db: 0.0, mute: false, to_mic: false, to_ear: true, to_voc: false });
        let preview = BusControl::new(PREVIEW_BUS, &tr!("app.bus_previews"), &self.bus_state(PREVIEW_BUS, preview_default));
        buses_ctl.push(preview.clone());

        for i in 0..self.modules.len() {
            let list = self.modules[i].buses();
            for (info, node) in list {
                if info.id == PREVIEW_BUS {
                    buses.push(Bus { ctl: preview.clone(), node });
                    continue;
                }
                let state = self.bus_state(&info.id, info.default.clone());
                let ctl = BusControl::new(&info.id, &info.name, &state);
                buses_ctl.push(ctl.clone());
                buses.push(Bus { ctl, node });
            }
        }

        let chain = self.working.build(&self.registry);
        let (mut graph, handle) = Graph::new(chain, voice, buses);
        graph.silence = self.silenced.clone();
        graph.duck = self.duck.clone();
        let (tx, rx) = channel();
        self.engine_tx.send(EngineMsg::Start(self.settings.audio.clone(), Box::new(graph), tx)).map_err(|_| anyhow!(tr!("app.engine_thread_gone")))?;
        match rx.recv().map_err(|_| anyhow!(tr!("app.engine_thread_gone")))? {
            Ok(info) => {
                let sr = info.sample_rate;
                self.engine = Some(info);
                self.engine_error = None;
                self.graph = Some(Arc::new(handle));
                self.buses = buses_ctl;
                for m in &mut self.modules {
                    m.on_engine_started(sr);
                }
                Ok(())
            }
            Err(e) => {
                self.engine_error = Some(format!("{e:#}"));
                self.buses = buses_ctl;
                Err(e)
            }
        }
    }

    pub fn stop_engine(&mut self) {
        let (tx, rx) = channel();
        if self.engine_tx.send(EngineMsg::Stop(tx)).is_ok() {
            let _ = rx.recv();
        }
        self.engine = None;
        self.graph = None;
    }

    pub fn sample_rate(&self) -> u32 {
        self.engine.as_ref().map(|e| e.sample_rate).unwrap_or(48_000)
    }

    /// Sends a rebuilt chain to the audio thread after a structural edit.
    fn push_chain(&mut self) {
        self.previewing = false;
        let sr = self.sample_rate() as f32;
        let chain = self.working.build(&self.registry);
        let latency = chain.latency_samples();
        if let (Some(g), Some(e)) = (&self.graph, &self.engine) {
            let _ = g.send(GraphCmd::SetChain(prepared_chain(chain, sr)));
            e.stats.chain_latency.store(latency as u32, Ordering::Relaxed);
        }
    }

    // ------------------------------------------------ chain editing

    pub fn set_param(&mut self, uid: u64, param: &str, value: f32) -> Result<f32> {
        let slot = self.working.slot(uid).ok_or_else(|| anyhow!(tr!("app.no_slot_uid", uid = uid)))?;
        let v = slot.params.set_by_id(param, value).ok_or_else(|| anyhow!(tr!("app.no_param_param", param = param)))?;
        self.dirty = true;
        if param == "grain" || param == "time" {
            self.refresh_latency();
        }
        Ok(v)
    }

    fn refresh_latency(&self) {
        // Latency depends on a few params; recompute from fresh instances.
        if let Some(e) = &self.engine {
            let mut total = 0usize;
            for s in &self.working.slots {
                if s.enabled.load(Ordering::Relaxed) {
                    if let Some(mut fx) = self.registry.create(&s.effect) {
                        for (k, v) in s.params.values() {
                            fx.params().set_by_id(&k, v);
                        }
                        fx.prepare(e.sample_rate as f32, 512);
                        total += fx.latency_samples();
                    }
                }
            }
            e.stats.chain_latency.store(total as u32, Ordering::Relaxed);
        }
    }

    pub fn set_slot_enabled(&mut self, uid: u64, on: bool) -> Result<()> {
        let slot = self.working.slot(uid).ok_or_else(|| anyhow!(tr!("app.no_slot_uid", uid = uid)))?;
        slot.enabled.store(on, Ordering::Relaxed);
        self.dirty = true;
        self.refresh_latency();
        Ok(())
    }

    pub fn add_effect(&mut self, effect: &str, index: Option<usize>) -> Result<u64> {
        let uid = self.working.add(effect, index, &self.registry)?;
        self.dirty = true;
        self.push_chain();
        Ok(uid)
    }

    pub fn remove_effect(&mut self, uid: u64) -> Result<()> {
        if !self.working.remove(uid) {
            bail!(tr!("app.no_slot_uid", uid = uid));
        }
        self.dirty = true;
        self.push_chain();
        Ok(())
    }

    pub fn move_effect(&mut self, uid: u64, index: usize) -> Result<()> {
        if !self.working.move_to(uid, index) {
            bail!(tr!("app.no_slot_uid", uid = uid));
        }
        self.dirty = true;
        self.push_chain();
        Ok(())
    }

    pub fn set_bypass(&mut self, on: bool) {
        self.working.bypass.store(on, Ordering::Relaxed);
        self.settings.bypass = on;
        self.save_settings();
        self.events.push(("state:updated".into(), Value::Null));
    }

    pub fn set_muted(&mut self, on: bool) {
        self.muted.store(on, Ordering::Relaxed);
        self.events.push(("state:updated".into(), Value::Null));
    }

    /// Mute all: silences everything Ditto sends, to the mic and to your ears.
    pub fn set_silenced(&mut self, on: bool) {
        self.silenced.store(on, Ordering::Relaxed);
        self.events.push(("state:updated".into(), Value::Null));
    }

    /// Changes ducking (takes effect at once, audio keeps running).
    pub fn set_ducking(&mut self, d: ditto_engine::DuckSettings) {
        let d = d.clamped();
        self.duck.set(&d);
        self.settings.ducking = d;
        self.save_settings();
        self.events.push(("state:updated".into(), Value::Null));
    }

    /// Which audio backend is running (None if audio is off).
    pub fn backend(&self) -> Option<io::BackendInfo> {
        self.engine.as_ref().map(|e| e.backend.clone())
    }

    pub fn silenced(&self) -> bool {
        self.silenced.load(Ordering::Relaxed)
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    // ------------------------------------------------ presets

    pub fn select_preset(&mut self, id: &str) -> Result<Vec<String>> {
        let p = self.presets.iter().find(|p| p.id == id).cloned().ok_or_else(|| anyhow!(tr!("app.no_preset_id", id = id)))?;
        let missing = self.working.load(&p, &self.registry);
        self.dirty = false;
        self.settings.active_preset = id.into();
        self.save_settings();
        self.push_chain();
        Ok(missing)
    }

    /// Saves the working chain. `name` None overwrites the active preset.
    pub fn save_preset(&mut self, name: Option<&str>) -> Result<String> {
        let chain = self.working.to_refs(&self.registry);
        let preset = match name {
            Some(n) => {
                let base = presets::slugify(n);
                let mut id = base.clone();
                let mut i = 2;
                while self.presets.iter().any(|p| p.id == id) {
                    id = format!("{base}-{i}");
                    i += 1;
                }
                Preset { id, name: n.to_string(), tags: vec!["Mine".into()], favorite: false, chain }
            }
            None => {
                let cur = self.presets.iter().find(|p| p.id == self.working.preset_id).cloned().ok_or_else(|| anyhow!(tr!("app.no_active_preset")))?;
                Preset { chain, ..cur }
            }
        };
        presets::save(&self.data.path("presets"), &preset)?;
        let id = preset.id.clone();
        match self.presets.iter_mut().find(|p| p.id == id) {
            Some(p) => *p = preset,
            None => self.presets.push(preset),
        }
        self.working.preset_id = id.clone();
        self.settings.active_preset = id.clone();
        self.dirty = false;
        self.save_settings();
        Ok(id)
    }

    pub fn update_preset_meta(&mut self, id: &str, name: Option<String>, favorite: Option<bool>, tags: Option<Vec<String>>) -> Result<()> {
        let p = self.presets.iter_mut().find(|p| p.id == id).ok_or_else(|| anyhow!(tr!("app.no_preset_id", id = id)))?;
        if let Some(n) = name {
            p.name = n;
        }
        if let Some(f) = favorite {
            p.favorite = f;
        }
        if let Some(t) = tags {
            p.tags = t;
        }
        let p = p.clone();
        presets::save(&self.data.path("presets"), &p)
    }

    pub fn delete_preset(&mut self, id: &str) -> Result<()> {
        if self.presets.len() <= 1 {
            bail!(tr!("app.cant_delete_last_preset"));
        }
        let _ = std::fs::remove_file(self.data.path("presets").join(format!("{id}.json")));
        self.presets.retain(|p| p.id != id);
        self.settings.hotkeys.retain(|b| b.action != format!("preset.{id}"));
        if self.working.preset_id == id {
            let first = self.presets[0].id.clone();
            self.select_preset(&first)?;
        }
        self.apply_hotkeys();
        Ok(())
    }

    /// Imports a preset from JSON text (sharing with friends).
    pub fn import_preset(&mut self, text: &str) -> Result<String> {
        let mut p: Preset = serde_json::from_str(text)?;
        let base = presets::slugify(&p.name);
        let mut id = base.clone();
        let mut i = 2;
        while self.presets.iter().any(|q| q.id == id) {
            id = format!("{base}-{i}");
            i += 1;
        }
        p.id = id.clone();
        presets::save(&self.data.path("presets"), &p)?;
        self.presets.push(p);
        Ok(id)
    }

    pub fn export_preset(&self, id: &str) -> Result<String> {
        let p = self.presets.iter().find(|p| p.id == id).ok_or_else(|| anyhow!(tr!("app.no_preset_id", id = id)))?;
        Ok(serde_json::to_string_pretty(p)?)
    }

    // ------------------------------------------------ buses, devices, settings

    /// A channel's current gain, mute and routing.
    pub fn current_bus(&self, id: &str) -> Option<BusState> {
        self.buses.iter().find(|b| b.id == id).map(|b| b.state())
    }

    pub fn bypass(&self) -> bool {
        self.working.bypass.load(Ordering::Relaxed)
    }

    pub fn set_bus(&mut self, id: &str, state: BusState) -> Result<()> {
        let ctl = self.buses.iter().find(|b| b.id == id).ok_or_else(|| anyhow!(tr!("app.no_bus_id", id = id)))?;
        ctl.apply(&state);
        self.settings.buses.insert(id.into(), state);
        self.save_settings();
        self.events.push(("state:updated".into(), Value::Null));
        Ok(())
    }

    pub fn set_audio(&mut self, audio: AudioSettings) -> Result<()> {
        self.settings.audio = audio;
        self.save_settings();
        self.restart_engine()
    }

    pub fn save_settings(&self) {
        let _ = save_json(&self.data.path("settings.json"), &self.settings);
    }

    pub fn list_devices(&self) -> Result<Value> {
        let h = io::host();
        Ok(json!({ "inputs": io::list_devices(&h, true)?.into_iter().map(|d| json!({"name": d.name, "default": d.is_default, "rate": d.sample_rate})).collect::<Vec<_>>(),
                   "outputs": io::list_devices(&h, false)?.into_iter().map(|d| json!({"name": d.name, "default": d.is_default, "rate": d.sample_rate})).collect::<Vec<_>>() }))
    }

    pub fn relocate_data(&mut self, new_root: &str) -> Result<()> {
        self.data.relocate(std::path::Path::new(new_root))
    }

    // ------------------------------------------------ actions and hotkeys

    pub fn actions(&self) -> Vec<ActionInfo> {
        let mut v = vec![
            ActionInfo::new("voice", "voice.bypass", &tr!("app.clean_voice_skip_all_effects"), false),
            ActionInfo::new("voice", "voice.mute", &tr!("app.mute_mic_toggle"), false),
            ActionInfo::new("voice", "voice.mute_hold", &tr!("app.mute_mic_while_held"), true),
            ActionInfo::new("voice", "app.mute_all", &tr!("app.mute_all_action"), false),
            ActionInfo::new("voice", "voice.next_preset", &tr!("app.next_preset"), false),
        ];
        for p in &self.presets {
            v.push(ActionInfo::new("voice", &format!("preset.{}", p.id), &tr!("app.preset_action", name = p.name), false));
        }
        for m in &self.modules {
            let settings = self.settings.modules.get(m.id()).cloned().unwrap_or_else(|| json!({}));
            v.extend(m.actions(&settings));
        }
        for x in self.extensions.list.iter().filter(|x| x.active()) {
            if let Some(md) = &x.manifest.module {
                for a in &md.actions {
                    v.push(ActionInfo::new(&format!("ext.{}", x.manifest.id), &format!("ext.{}.{}", x.manifest.id, a.id), &format!("{}: {}", x.manifest.name, a.name), a.hold));
                }
            }
        }
        v
    }

    pub fn start_hotkeys(&mut self, tx: Sender<HotkeyEvent>) {
        self.hotkey_tx = Some(tx.clone());
        self.connect_midi();
        if !self.hotkeys_started {
            hotkeys::start(tx);
            self.hotkeys_started = true;
        }
        self.apply_hotkeys();
    }

    pub fn apply_hotkeys(&self) {
        if !self.hotkeys_started {
            return;
        }
        let list: Vec<(String, String)> = self.settings.hotkeys.iter().map(|b| (b.action.clone(), b.chord.clone())).collect();
        hotkeys::set_bindings(&list);
    }

    /// Binds `chord` to `action` (None unbinds). A chord used elsewhere moves here.
    pub fn bind(&mut self, action: &str, chord: Option<&str>) -> Result<()> {
        self.settings.hotkeys.retain(|b| b.action != action);
        if let Some(c) = chord {
            let parsed = hotkeys::Chord::parse(c).ok_or_else(|| anyhow!(tr!("app.cant_read_hotkey_name", name = c)))?;
            let norm = parsed.format();
            self.settings.hotkeys.retain(|b| hotkeys::Chord::parse(&b.chord) != Some(parsed));
            self.settings.hotkeys.push(Binding { action: action.into(), chord: norm });
        }
        self.save_settings();
        self.apply_hotkeys();
        Ok(())
    }

    pub fn on_hotkey(&mut self, ev: HotkeyEvent) {
        match ev {
            HotkeyEvent::Pressed { action } => self.run_action(&action, true),
            HotkeyEvent::Released { action } => self.run_action(&action, false),
            HotkeyEvent::Captured { chord } => self.events.push(("hotkey:captured".into(), json!({ "chord": chord }))),
            HotkeyEvent::Midi { msg, ch, value } => self.on_midi(&msg, ch, value),
        }
    }

    // ------------------------------------------------ MIDI

    /// (Re)opens the MIDI input named in settings.
    pub fn connect_midi(&mut self) {
        self.midi = None;
        self.midi_error = None;
        let (Some(name), Some(tx)) = (self.settings.controls.midi_input.clone(), self.hotkey_tx.clone()) else { return };
        match crate::midi::connect(&name, tx) {
            Ok(c) => self.midi = Some(c),
            Err(e) => self.midi_error = Some(format!("{e:#}")),
        }
    }

    pub fn midi_status(&self) -> Value {
        json!({ "connected": self.midi.as_ref().map(|m| m.name.clone()), "error": self.midi_error, "inputs": crate::midi::list_inputs() })
    }

    /// The next MIDI message is reported as `midi:captured` instead of acting.
    pub fn midi_learn(&mut self, on: bool) {
        self.midi_learn = on;
    }

    fn on_midi(&mut self, msg: &str, ch: u8, value: f32) {
        if self.midi_learn {
            // Ignore note-offs and CCs at rest so the first real touch wins.
            if value > 0.0 {
                self.midi_learn = false;
                self.events.push(("midi:captured".into(), json!({ "msg": msg, "ch": ch })));
            }
            return;
        }
        let targets: Vec<String> = self.settings.controls.midi.iter().filter(|b| crate::midi::matches(&b.msg, msg, ch)).map(|b| b.target.clone()).collect();
        for t in targets {
            if let Some(rest) = t.strip_prefix("param:") {
                let Some((fx, param)) = rest.rsplit_once(':') else { continue };
                let Some(spec) = self.registry.info(fx).and_then(|i| i.params.iter().find(|p| p.id == param).cloned()) else { continue };
                if let Some(slot) = self.working.slots.iter().find(|s| s.effect == fx) {
                    slot.params.set_by_id(param, spec.min + value * (spec.max - spec.min));
                    self.dirty = true;
                }
            } else if let Some(bus) = t.strip_prefix("bus:") {
                let db = if value < 0.01 { -60.0 } else { (40.0 * value.log10() + 6.0).max(-60.0) };
                if let Some(ctl) = self.buses.iter().find(|b| b.id == bus) {
                    let mut st = self.settings.buses.get(bus).cloned().unwrap_or_else(|| ctl.state());
                    st.gain_db = db;
                    ctl.apply(&st);
                    self.settings.buses.insert(bus.into(), st);
                    self.settings_dirty = true;
                }
            } else if msg.starts_with("cc:") {
                let key = format!("{msg}@{ch}");
                let was = self.cc_down.get(&key).copied().unwrap_or(false);
                let now = value >= 0.5;
                if now != was {
                    self.cc_down.insert(key, now);
                    self.run_action(&t, now);
                }
            } else {
                self.run_action(&t, value > 0.0);
            }
        }
    }

    pub fn run_action(&mut self, action: &str, pressed: bool) {
        let mut changed = true;
        match (action, pressed) {
            ("voice.bypass", true) => {
                let on = !self.working.bypass.load(Ordering::Relaxed);
                self.set_bypass(on);
                self.toast(&if on { tr!("app.clean_voice_on") } else { tr!("app.clean_voice_off") });
            }
            ("voice.mute", true) => {
                let on = !self.muted.load(Ordering::Relaxed);
                self.set_muted(on);
                self.toast(&if on { tr!("app.mic_muted_toast") } else { tr!("app.mic_live") });
            }
            ("voice.mute_hold", p) => self.set_muted(p),
            ("app.mute_all", true) => {
                let on = !self.silenced();
                self.set_silenced(on);
                self.toast(&if on { tr!("app.all_muted_toast") } else { tr!("app.all_unmuted_toast") });
            }
            ("voice.next_preset", true) => {
                let i = self.presets.iter().position(|p| p.id == self.working.preset_id).map(|i| (i + 1) % self.presets.len()).unwrap_or(0);
                let id = self.presets[i].id.clone();
                let name = self.presets[i].name.clone();
                let _ = self.select_preset(&id);
                self.toast(&tr!("app.preset_toast", name = name));
            }
            (a, true) if a.starts_with("preset.") => {
                let id = a.trim_start_matches("preset.").to_string();
                if self.select_preset(&id).is_ok() {
                    let name = self.presets.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default();
                    self.toast(&tr!("app.preset_toast", name = name));
                }
            }
            (a, p) if a.starts_with("ext.") => {
                changed = false;
                // Extension modules get their actions in their page frame.
                if let Some((ext, id)) = a["ext.".len()..].rsplit_once('.') {
                    if self.extensions.get(ext).is_some_and(|x| x.active()) {
                        self.events.push(("ext:action".into(), json!({ "ext": ext, "id": id, "pressed": p })));
                    }
                }
            }
            (a, p) => {
                changed = false;
                // Module actions are named "<module id>.<action>".
                let prefix = a.split('.').next().unwrap_or_default();
                let module = self.modules.iter().find(|m| m.id() == prefix).map(|m| m.id().to_string());
                if let Some(mid) = module {
                    self.with_module(&mid, |m, ctx| {
                        m.on_action(a, p, ctx);
                        Ok(Value::Null)
                    })
                    .ok();
                }
            }
        }
        if changed {
            self.events.push(("state:changed".into(), Value::Null));
        }
    }

    /// Re-reads presets from disk (after a pack added some).
    pub fn reload_presets(&mut self) {
        self.presets = presets::load_dir(&self.data.path("presets"));
    }

    /// A toast from a module or extension.
    pub fn module_toast(&mut self, msg: &str) {
        self.toast(msg);
    }

    /// Asks the app to restart the remote-control server with new settings.
    pub fn request_remote_restart(&mut self) {
        self.events.push(("remote:restart".into(), Value::Null));
    }

    /// Tells the UI to refresh its state.
    pub fn notify_changed(&mut self) {
        self.events.push(("state:changed".into(), Value::Null));
    }

    fn toast(&mut self, msg: &str) {
        self.events.push(("toast".into(), json!({ "message": msg })));
    }

    // ------------------------------------------------ modules

    /// Runs `f` with a module and a context, then applies its requests.
    pub fn with_module<F>(&mut self, id: &str, f: F) -> Result<Value>
    where
        F: FnOnce(&mut dyn Module, &mut ModuleCtx) -> Result<Value>,
    {
        let i = self.modules.iter().position(|m| m.id() == id).ok_or_else(|| anyhow!(tr!("app.no_module_id", id = id)))?;
        let mut settings = self.settings.modules.get(id).cloned().unwrap_or_else(|| json!({}));
        let before = settings.clone();
        let mut requests = Vec::new();
        let sr = self.sample_rate();
        let module_id = self.modules[i].id().to_string();
        let result = {
            let mut ctx = ModuleCtx::new(&module_id, &self.data, sr, &mut settings, &mut self.events, &mut requests);
            f(self.modules[i].as_mut(), &mut ctx)
        };
        if settings != before {
            self.settings.modules.insert(id.into(), settings);
            self.save_settings();
        }
        self.apply_requests(requests);
        result
    }

    pub fn module_call(&mut self, id: &str, cmd: &str, args: Value) -> Result<Value> {
        let cmd = cmd.to_string();
        self.with_module(id, move |m, ctx| m.call(&cmd, args, ctx))
    }

    fn apply_requests(&mut self, reqs: Vec<HostRequest>) {
        for r in reqs {
            match r {
                HostRequest::RebuildAudio => {
                    if let Err(e) = self.restart_engine() {
                        self.toast(&tr!("app.audio_restart_failed_error", error = e));
                    }
                }
                HostRequest::RefreshActions => self.events.push(("state:changed".into(), Value::Null)),
                HostRequest::Toast(m) => self.toast(&m),
            }
        }
    }

    /// Housekeeping, about 20 times a second.
    pub fn tick(&mut self) {
        if let Some(g) = &self.graph {
            g.collect_trash();
        }
        self.ticks += 1;
        if self.ticks % 20 == 0 {
            self.cpu.sample();
            if self.settings_dirty {
                self.settings_dirty = false;
                self.save_settings();
            }
            // Hot reload: extension files or builder effects changed on disk.
            if self.extensions.changed() || dir_stamp(&self.data.path("effects")) != self.effects_stamp {
                self.reload_effects();
            }
            if self.extensions.refresh_trips() {
                let tripped: Vec<String> = self.extensions.list.iter().filter(|x| x.tripped).map(|x| x.manifest.name.clone()).collect();
                for n in tripped {
                    self.toast(&tr!("app.extension_tripped", name = n));
                }
                self.events.push(("extensions:changed".into(), Value::Null));
            }
        }
        let ids: Vec<String> = self.modules.iter().map(|m| m.id().to_string()).collect();
        for id in ids {
            let _ = self.with_module(&id, |m, ctx| {
                m.tick(ctx);
                Ok(Value::Null)
            });
        }
    }

    pub fn take_events(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.events)
    }

    // ------------------------------------------------ themes

    pub fn list_themes(&self) -> Vec<String> {
        let mut v = vec!["studio".to_string()];
        v.extend(BUILTIN_THEMES.iter().map(|(n, _)| n.to_string()));
        if let Ok(rd) = std::fs::read_dir(self.data.path("themes")) {
            for e in rd.flatten() {
                if e.path().join("theme.css").exists() {
                    v.push(e.file_name().to_string_lossy().into_owned());
                }
            }
        }
        for x in self.extensions.list.iter().filter(|x| x.active() && x.manifest.kind == crate::extensions::Kind::Theme) {
            v.push(format!("ext:{}", x.manifest.id));
        }
        let mut seen = std::collections::HashSet::new();
        v.retain(|n| seen.insert(n.clone()));
        v
    }

    pub fn theme_css(&self, name: &str) -> String {
        if let Some(id) = name.strip_prefix("ext:") {
            return self.extensions.theme_css(id).unwrap_or_default();
        }
        if let Some((_, css)) = BUILTIN_THEMES.iter().find(|(n, _)| *n == name) {
            return css.to_string();
        }
        if name == "studio" || name.contains("..") || name.contains('/') || name.contains('\\') {
            return String::new();
        }
        std::fs::read_to_string(self.data.path("themes").join(name).join("theme.css")).unwrap_or_default()
    }

    pub fn save_theme_css(&mut self, name: &str, css: &str) -> Result<()> {
        if BUILTIN_THEMES.iter().any(|(n, _)| *n == name) {
            bail!(tr!("app.name_is_built_in_save", name = name));
        }
        if name == "studio" || name.starts_with("ext:") || name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
            bail!(tr!("app.pick_theme_name_other_than"));
        }
        let dir = self.data.path("themes").join(name);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("theme.css"), css)?;
        Ok(())
    }

    pub fn set_theme(&mut self, name: &str) {
        self.settings.appearance.theme = name.into();
        self.save_settings();
    }

    // ------------------------------------------------ snapshots

    pub fn snapshot(&self) -> Snapshot {
        let sr = self.sample_rate() as f32;
        let chain = self
            .working
            .slots
            .iter()
            .map(|s| {
                let info = self.registry.info(&s.effect);
                let lat = self.registry.create(&s.effect).map(|mut fx| {
                    for (k, v) in s.params.values() {
                        fx.params().set_by_id(&k, v);
                    }
                    fx.prepare(sr, 512);
                    fx.latency_samples() as f32 / sr * 1000.0
                });
                SlotView {
                    uid: s.uid,
                    effect: s.effect.clone(),
                    name: info.map(|i| i.name.clone()).unwrap_or_else(|| s.effect.clone()),
                    category: info.map(|i| i.category.clone()).unwrap_or_default(),
                    description: info.map(|i| i.description.clone()).unwrap_or_default(),
                    author: info.map(|i| i.author.clone()).unwrap_or_default(),
                    version: info.map(|i| i.version).unwrap_or(1),
                    enabled: s.enabled.load(Ordering::Relaxed),
                    latency_ms: lat.unwrap_or(0.0),
                    params: s.params.specs().iter().enumerate().map(|(i, spec)| ParamView { spec: spec.clone(), value: s.params.get(i) }).collect(),
                }
            })
            .collect();
        let engine = match &self.engine {
            Some(e) => EngineView {
                running: true,
                error: None,
                warnings: e.warnings.clone(),
                input: e.input.clone(),
                send: e.sinks.iter().find(|s| s.role == SinkRole::Mic).map(|s| s.device.clone()),
                monitor: e.sinks.iter().find(|s| s.role == SinkRole::Ear).map(|s| s.device.clone()),
                sample_rate: e.sample_rate,
                backend: e.backend.clone(),
            },
            None => EngineView { error: self.engine_error.clone(), ..Default::default() },
        };
        Snapshot {
            settings: self.settings.clone(),
            presets: self.presets.clone(),
            active_preset: self.working.preset_id.clone(),
            dirty: self.dirty,
            previewing: self.previewing,
            bypass: self.working.bypass.load(Ordering::Relaxed),
            muted: self.muted.load(Ordering::Relaxed),
            silenced: self.silenced.load(Ordering::Relaxed),
            chain,
            effects: self.registry.list(),
            buses: self.buses.iter().map(|b| BusView { id: b.id.clone(), name: b.name.clone(), state: b.state() }).collect(),
            actions: self.actions(),
            modules: self.modules.iter().map(|m| ModuleView { id: m.id().into(), name: m.name().into() }).collect(),
            engine,
            data_dir: self.data.root().to_string_lossy().into_owned(),
        }
    }

    pub fn meters(&self) -> Meters {
        let Some(e) = &self.engine else { return Meters { cpu_percent: self.cpu.percent(), ..Meters::default() } };
        let rate = e.sample_rate as f32;
        let in_block = e.stats.in_block.load(Ordering::Relaxed) as f32;
        let chain = e.stats.chain_latency.load(Ordering::Relaxed) as f32;
        let mut latency = BTreeMap::new();
        let mut underruns = 0;
        for s in &e.sinks {
            let out_block = s.stats.out_block.load(Ordering::Relaxed) as f32 * rate / s.sample_rate as f32;
            let buffered = s.stats.buffered.load(Ordering::Relaxed) as f32;
            let key = if s.role == SinkRole::Mic { "mic" } else { "ear" };
            latency.insert(key.to_string(), (in_block + out_block + buffered + chain) / rate * 1000.0);
            underruns += s.stats.underruns.load(Ordering::Relaxed);
        }
        Meters {
            input: e.stats.in_peak(),
            mic: e.stats.out_peak(),
            ear: e.stats.ear_peak(),
            buses: self.buses.iter().map(|b| (b.id.clone(), b.peak())).collect(),
            latency_ms: latency,
            underruns,
            chain_latency_ms: chain / rate * 1000.0,
            cpu_percent: self.cpu.percent(),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop_engine();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> (tempfile::TempDir, Host) {
        let tmp = tempfile::tempdir().unwrap();
        let data = DataDir::at(tmp.path().join("data")).unwrap();
        (tmp, Host::new(data).unwrap())
    }

    #[test]
    fn first_run_writes_builtin_presets_and_loads_active() {
        let (_t, h) = host();
        assert_eq!(h.presets.len(), presets::builtin().len());
        let snap = h.snapshot();
        assert_eq!(snap.active_preset, "radio-pilot");
        assert_eq!(snap.chain.len(), 4);
        assert!(snap.chain.iter().any(|s| s.effect == "core.pitch"));
        assert!(!snap.engine.running);
    }

    #[test]
    fn edit_save_as_and_reload() {
        let (t, mut h) = host();
        h.select_preset("deep").unwrap();
        let pitch = h.working.slots.iter().find(|s| s.effect == "core.pitch").unwrap().uid;
        h.set_param(pitch, "semitones", -8.0).unwrap();
        assert!(h.snapshot().dirty);
        let echo = h.add_effect("core.echo", None).unwrap();
        h.set_slot_enabled(echo, false).unwrap();
        let id = h.save_preset(Some("My Deep")).unwrap();
        assert_eq!(id, "my-deep");
        drop(h);

        let data = DataDir::at(t.path().join("data")).unwrap();
        let h2 = Host::new(data).unwrap();
        let snap = h2.snapshot();
        assert_eq!(snap.active_preset, "my-deep");
        assert_eq!(snap.chain.len(), 3);
        assert!(!snap.chain[2].enabled);
        let st = snap.chain[1].params.iter().find(|p| p.spec.id == "semitones").unwrap().value;
        assert_eq!(st, -8.0);
    }

    #[test]
    fn bindings_normalize_and_move() {
        let (_t, mut h) = host();
        h.bind("preset.demon", Some("ctrl+alt+b")).unwrap();
        assert!(h.settings.hotkeys.iter().any(|b| b.action == "preset.demon" && b.chord == "Ctrl+Alt+B"));
        // The default bypass binding used that chord, so it moved.
        assert!(!h.settings.hotkeys.iter().any(|b| b.action == "voice.bypass"));
        assert!(h.bind("x", Some("Ctrl+Nope")).is_err());
    }

    #[test]
    fn actions_toggle_bypass_and_switch_presets() {
        let (_t, mut h) = host();
        h.run_action("voice.bypass", true);
        assert!(h.snapshot().bypass);
        h.run_action("preset.robot", true);
        assert_eq!(h.snapshot().active_preset, "robot");
        assert!(h.take_events().iter().any(|(n, _)| n == "toast"));
    }

    #[test]
    fn builder_preview_needs_no_save_and_stops_cleanly() {
        let (_t, mut h) = host();
        let def = CompositeDef {
            name: "Test".into(),
            blocks: vec![composite::Block { effect: "core.pitch".into(), ..Default::default() }],
            ..Default::default()
        };
        h.preview_composite(def.clone(), true).unwrap();
        assert!(h.snapshot().previewing);
        h.preview_composite(def, false).unwrap();
        h.stop_preview();
        assert!(!h.snapshot().previewing);
        assert!(h.registry.info("preview.builder").is_none(), "preview isn't registered for presets");
        let bad = CompositeDef { name: "Bad".into(), blocks: vec![composite::Block { effect: "nope".into(), ..Default::default() }], ..Default::default() };
        assert!(h.preview_composite(bad, true).is_err());
    }

    #[test]
    fn builtin_themes_are_listed_and_read_only() {
        let (_t, mut h) = host();
        let names = h.list_themes();
        for n in ["studio", "midnight", "paper", "oled"] {
            assert!(names.iter().any(|x| x == n), "{n} missing");
        }
        assert!(h.theme_css("paper").contains("--bg"));
        assert!(h.save_theme_css("paper", ":root{}").is_err());
        h.save_theme_css("mine", ":root{--accent:red}").unwrap();
        assert_eq!(h.list_themes().iter().filter(|x| *x == "mine").count(), 1);
    }

    #[test]
    fn import_export_preset() {
        let (_t, mut h) = host();
        let text = h.export_preset("demon").unwrap();
        let id = h.import_preset(&text).unwrap();
        assert_eq!(id, "demon-2");
        h.delete_preset(&id).unwrap();
        assert!(!h.presets.iter().any(|p| p.id == id));
    }
}
