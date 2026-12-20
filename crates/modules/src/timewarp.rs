//! Time-Warp: hold a key to go silent; release and everything you said plays
//! back sped up, slowed down, reversed or pitched. Also "replay that", which
//! plays the last few seconds of your voice again.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use ditto_engine::{BusState, Node};
use ditto_host::{ActionInfo, BusInfo, HostRequest, Module, ModuleCtx, PREVIEW_BUS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audio::{self, Player, Tap, TapControl, Voice};
use crate::Both;
use ditto_strings::tr;

pub const ID: &str = "timewarp";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PitchMode {
    /// Time-stretched: speed changes, pitch stays.
    #[default]
    Keep,
    /// Like a tape deck: faster is higher, slower is deeper.
    Tape,
    /// Speed and pitch set separately.
    Custom,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Talk {
    /// Your mic stays muted until the replay finishes.
    #[default]
    Mute,
    /// Your live voice comes back right away, over the replay.
    Mix,
    /// Talking stops the replay.
    Stop,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Slot {
    pub id: String,
    pub name: String,
    pub speed: f32,
    pub pitch: PitchMode,
    /// Pitch offset for Custom mode.
    pub semitones: f32,
    pub reverse: bool,
    /// Trim silence at the ends and shorten long pauses.
    pub trim: bool,
    /// Capture your processed voice (current preset) instead of the clean mic.
    pub with_fx: bool,
    pub talk: Talk,
    pub max_secs: f32,
}

impl Default for Slot {
    fn default() -> Self {
        Self { id: String::new(), name: "New binding".into(), speed: 1.5, pitch: PitchMode::Keep, semitones: 0.0, reverse: false, trim: true, with_fx: false, talk: Talk::Mute, max_secs: 60.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WarpSettings {
    pub slots: Vec<Slot>,
    /// Seconds kept for "replay that".
    pub replay_secs: f32,
    /// The binding whose speed / pitch "replay" uses; None plays it as said.
    pub replay_slot: Option<String>,
}

impl Default for WarpSettings {
    fn default() -> Self {
        let s = |id: &str, name: &str, speed: f32, pitch: PitchMode, reverse: bool| Slot { id: id.into(), name: name.into(), speed, pitch, reverse, ..Default::default() };
        Self {
            slots: vec![
                s("ff", "Fast-forward", 2.0, PitchMode::Keep, false),
                s("slow", "Slow-mo", 0.5, PitchMode::Tape, false),
                s("chip", "Chipmunk rant", 1.6, PitchMode::Tape, false),
                s("rev", "Backwards", 1.0, PitchMode::Keep, true),
            ],
            replay_secs: 30.0,
            replay_slot: None,
        }
    }
}

/// Processes a held take into what gets played, and at what rate.
pub fn render(x: &[f32], rate: u32, slot: &Slot) -> (Vec<f32>, f64) {
    let mut x = if slot.trim { audio::squeeze_silence(x, rate, 300) } else { x.to_vec() };
    if x.is_empty() {
        return (x, 1.0);
    }
    if slot.reverse {
        x.reverse();
    }
    audio::fade(&mut x, rate as usize / 200);
    let speed = slot.speed.clamp(0.25, 4.0);
    match slot.pitch {
        PitchMode::Keep => (audio::stretch(&x, rate, speed), 1.0),
        PitchMode::Tape => (x, speed as f64),
        PitchMode::Custom => {
            let r = 2f32.powf(slot.semitones.clamp(-24.0, 24.0) / 12.0);
            (audio::stretch(&x, rate, speed / r), r as f64)
        }
    }
}

/// `test` plays only in your ears and leaves the mic alone.
enum Phase {
    Idle,
    Holding { slot: Slot, since: Instant, test: bool },
    Processing { slot: Slot, rx: Receiver<(Vec<f32>, f64)>, test: bool },
    Playing { slot: Slot, voice: u64, test: bool },
}

pub struct TimeWarp {
    rate: u32,
    tap: Option<Tap>,
    ctl: Option<TapControl>,
    player: Option<Player>,
    /// Plays tests to your ears only (the shared preview channel).
    preview: Option<Player>,
    phase: Phase,
    /// A replay played as said (no binding), so it can be stopped.
    replay_voice: Option<u64>,
    next_voice: u64,
    last_emit: Instant,
}

impl Default for TimeWarp {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeWarp {
    pub fn new() -> Self {
        Self { rate: 48_000, tap: None, ctl: None, player: None, preview: None, phase: Phase::Idle, replay_voice: None, next_voice: 1, last_emit: Instant::now() }
    }

    fn cfg(ctx: &ModuleCtx) -> WarpSettings {
        serde_json::from_value(ctx.settings.clone()).unwrap_or_default()
    }

    fn set_voice(&self, open: bool) {
        if let Some(c) = &self.ctl {
            c.voice_open.store(open, Ordering::Relaxed);
        }
    }

    fn phase_name(&self) -> &'static str {
        match self.phase {
            Phase::Idle => "idle",
            Phase::Holding { .. } => "holding",
            Phase::Processing { .. } => "processing",
            Phase::Playing { .. } => "playing",
        }
    }

    fn emit_state(&mut self, ctx: &mut ModuleCtx) {
        let (slot, secs, level) = match &self.phase {
            Phase::Holding { slot, since, .. } => (Some(slot.id.clone()), since.elapsed().as_secs_f32(), self.tap.as_ref().map_or(0.0, |t| t.level(self.rate as usize / 20))),
            Phase::Processing { slot, .. } | Phase::Playing { slot, .. } => (Some(slot.id.clone()), 0.0, 0.0),
            Phase::Idle => (None, 0.0, 0.0),
        };
        let test = matches!(self.phase, Phase::Holding { test: true, .. } | Phase::Processing { test: true, .. } | Phase::Playing { test: true, .. });
        let phase = if self.replay_voice.is_some() && matches!(self.phase, Phase::Idle) { "playing" } else { self.phase_name() };
        ctx.emit("state", json!({ "phase": phase, "slot": slot, "secs": secs, "level": level, "test": test, "stoppable": self.stoppable() }));
        self.last_emit = Instant::now();
    }

    fn player_for(&mut self, test: bool) -> Option<&mut Player> {
        if test {
            self.preview.as_mut()
        } else {
            self.player.as_mut()
        }
    }

    fn stop_playback(&mut self) {
        if let Phase::Playing { voice, test, .. } = self.phase {
            if let Some(p) = self.player_for(test) {
                p.stop(voice);
            }
        }
    }

    fn press(&mut self, slot: Slot, test: bool, ctx: &mut ModuleCtx) -> Result<()> {
        self.stop_playback();
        let (tap, ctl) = match (&mut self.tap, &self.ctl) {
            (Some(t), Some(c)) => (t, c),
            _ => bail!(tr!("timewarp.audio_isnt_running")),
        };
        ctl.processed.store(slot.with_fx, Ordering::Relaxed);
        tap.start_take(self.rate as usize / 20);
        if !test {
            self.set_voice(false);
        }
        self.phase = Phase::Holding { slot, since: Instant::now(), test };
        self.emit_state(ctx);
        Ok(())
    }

    fn release(&mut self, ctx: &mut ModuleCtx) {
        let Phase::Holding { slot, test, .. } = std::mem::replace(&mut self.phase, Phase::Idle) else { return };
        let take = self.tap.as_mut().and_then(Tap::stop_take).unwrap_or_default();
        if slot.talk == Talk::Mix {
            self.set_voice(true);
        }
        let rate = self.rate;
        let (tx, rx) = channel();
        let s = slot.clone();
        std::thread::spawn(move || {
            let _ = tx.send(render(&take, rate, &s));
        });
        self.phase = Phase::Processing { slot, rx, test };
        self.emit_state(ctx);
    }

    fn finish(&mut self, ctx: &mut ModuleCtx) {
        self.phase = Phase::Idle;
        self.set_voice(true);
        self.emit_state(ctx);
    }

    /// Something is being warped or played back that `stop` would end.
    fn stoppable(&self) -> bool {
        self.replay_voice.is_some() || matches!(self.phase, Phase::Processing { .. } | Phase::Playing { .. })
    }

    /// Ends a replay or warped playback now and gives you your voice back.
    fn stop(&mut self, ctx: &mut ModuleCtx) {
        if let Some(v) = self.replay_voice.take() {
            if let Some(p) = &mut self.player {
                p.stop(v);
            }
        }
        if matches!(self.phase, Phase::Processing { .. } | Phase::Playing { .. }) {
            self.stop_playback();
            self.finish(ctx);
        } else {
            self.emit_state(ctx);
        }
    }

    /// The replay key: plays the last few seconds, or stops a replay that's playing.
    fn replay(&mut self, ctx: &mut ModuleCtx) -> Result<()> {
        if self.stoppable() {
            self.stop(ctx);
            return Ok(());
        }
        let cfg = Self::cfg(ctx);
        let n = (cfg.replay_secs * self.rate as f32) as usize;
        let x = self.tap.as_mut().ok_or_else(|| anyhow!(tr!("timewarp.audio_isnt_running")))?.last(n);
        let x = audio::trim(&x, self.rate).ok_or_else(|| anyhow!(tr!("timewarp.nothing_to_replay_its_been")))?;
        if !matches!(self.phase, Phase::Idle | Phase::Holding { .. }) {
            self.stop_playback();
            self.finish(ctx);
        }
        // Through the chosen binding (speed, pitch, reverse…) or as said.
        let Some(slot) = cfg.replay_slot.as_deref().and_then(|id| cfg.slots.iter().find(|s| s.id == id).cloned()) else {
            let id = self.next_voice;
            self.next_voice += 1;
            self.player.as_mut().ok_or_else(|| anyhow!(tr!("timewarp.audio_isnt_running")))?.play(Voice::new(id, Arc::new(x)))?;
            self.replay_voice = Some(id);
            self.emit_state(ctx);
            return Ok(());
        };
        if matches!(self.phase, Phase::Holding { .. }) {
            return Ok(());
        }
        let rate = self.rate;
        let (tx, rx) = channel();
        let s = slot.clone();
        std::thread::spawn(move || {
            let _ = tx.send(render(&x, rate, &s));
        });
        self.phase = Phase::Processing { slot, rx, test: false };
        self.emit_state(ctx);
        Ok(())
    }

    fn slot_by_id(cfg: &WarpSettings, id: &str) -> Result<Slot> {
        cfg.slots.iter().find(|s| s.id == id).cloned().ok_or_else(|| anyhow!(tr!("timewarp.no_time_warp_binding_id", id = id)))
    }
}

impl Module for TimeWarp {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        "Time-Warp"
    }

    fn actions(&self, settings: &Value) -> Vec<ActionInfo> {
        slot_actions(&serde_json::from_value(settings.clone()).unwrap_or_default())
    }

    fn buses(&mut self) -> Vec<(BusInfo, Box<dyn Node>)> {
        let (player, pnode) = Player::new();
        let (preview, vnode) = Player::new();
        let (tap, tnode, ctl) = Tap::new(60.0, self.rate);
        self.player = Some(player);
        self.preview = Some(preview);
        self.tap = Some(tap);
        self.ctl = Some(ctl);
        self.phase = Phase::Idle;
        vec![(BusInfo { id: "timewarp".into(), name: tr!("timewarp.bus_timewarp"), default: BusState { gain_db: 0.0, mute: false, to_mic: true, to_ear: false, to_voc: false } }, Box::new(Both(pnode, tnode))),
            (BusInfo { id: PREVIEW_BUS.into(), name: String::new(), default: BusState { gain_db: 0.0, mute: false, to_mic: false, to_ear: true, to_voc: false } }, Box::new(vnode)),
        ]
    }

    fn on_engine_started(&mut self, sample_rate: u32) {
        self.rate = sample_rate;
        if let Some(t) = &mut self.tap {
            t.set_rate(60.0, sample_rate);
        }
    }

    fn on_action(&mut self, action: &str, pressed: bool, ctx: &mut ModuleCtx) {
        let cfg = Self::cfg(ctx);
        let r: Result<()> = (|| {
            if let Some(id) = action.strip_prefix("timewarp.hold.") {
                if pressed {
                    let slot = Self::slot_by_id(&cfg, id)?;
                    self.press(slot, false, ctx)?;
                } else if matches!(&self.phase, Phase::Holding { slot, .. } if slot.id == id) {
                    self.release(ctx);
                }
            } else if action == "timewarp.replay" && pressed {
                self.replay(ctx)?;
            } else if action == "timewarp.stop" && pressed {
                self.stop(ctx);
            }
            Ok(())
        })();
        if let Err(e) = r {
            ctx.toast(e.to_string());
        }
    }

    fn call(&mut self, cmd: &str, args: Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let mut cfg = Self::cfg(ctx);
        Ok(match cmd {
            "settings" => json!(cfg),
            "actions" => json!(slot_actions(&cfg)),
            "save_slot" => {
                let mut slot: Slot = serde_json::from_value(args.get("slot").cloned().unwrap_or(Value::Null))?;
                if slot.id.is_empty() {
                    slot.id = format!("s{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) % 0xffffff);
                }
                slot.speed = slot.speed.clamp(0.25, 4.0);
                slot.max_secs = slot.max_secs.clamp(2.0, 120.0);
                match cfg.slots.iter_mut().find(|s| s.id == slot.id) {
                    Some(s) => *s = slot.clone(),
                    None => cfg.slots.push(slot.clone()),
                }
                *ctx.settings = serde_json::to_value(&cfg)?;
                ctx.request(HostRequest::RefreshActions);
                json!(slot)
            }
            "delete_slot" => {
                let id: String = serde_json::from_value(args.get("id").cloned().unwrap_or(Value::Null))?;
                cfg.slots.retain(|s| s.id != id);
                *ctx.settings = serde_json::to_value(&cfg)?;
                ctx.request(HostRequest::RefreshActions);
                Value::Null
            }
            "set_replay_secs" => {
                cfg.replay_secs = args.get("secs").and_then(Value::as_f64).unwrap_or(30.0).clamp(5.0, 60.0) as f32;
                *ctx.settings = serde_json::to_value(&cfg)?;
                Value::Null
            }
            "replay" => {
                self.replay(ctx)?;
                Value::Null
            }
            "set_replay_slot" => {
                cfg.replay_slot = args.get("id").and_then(Value::as_str).map(String::from);
                *ctx.settings = serde_json::to_value(&cfg)?;
                Value::Null
            }
            // The page's test button: like the hotkey, but heard only by you.
            "test" => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                if args.get("pressed").and_then(Value::as_bool).unwrap_or(false) {
                    let slot = Self::slot_by_id(&cfg, id)?;
                    self.press(slot, true, ctx)?;
                } else if matches!(&self.phase, Phase::Holding { slot, .. } if slot.id == id) {
                    self.release(ctx);
                }
                Value::Null
            }
            "stop" => {
                self.stop(ctx);
                Value::Null
            }
            "status" => json!({ "phase": self.phase_name(), "stoppable": self.stoppable() }),
            other => bail!(tr!("timewarp.timewarp_unknown_command_other", other = other)),
        })
    }

    fn tick(&mut self, ctx: &mut ModuleCtx) {
        if let Some(t) = &mut self.tap {
            t.drain();
        }
        match &self.phase {
            Phase::Holding { slot, since, .. } => {
                if since.elapsed().as_secs_f32() >= slot.max_secs {
                    self.release(ctx);
                    ctx.toast(tr!("timewarp.time_warp_reached_max_hold"));
                } else if self.last_emit.elapsed().as_millis() >= 100 {
                    self.emit_state(ctx);
                }
            }
            Phase::Processing { rx, slot, test } => {
                if let Ok((x, rate)) = rx.try_recv() {
                    let slot = slot.clone();
                    let test = *test;
                    if x.is_empty() {
                        self.finish(ctx);
                        return;
                    }
                    let id = self.next_voice;
                    self.next_voice += 1;
                    let mut v = Voice::new(id, Arc::new(x));
                    v.rate = rate;
                    let ok = self.player_for(test).map(|p| p.play(v).is_ok()).unwrap_or(false);
                    if ok {
                        self.phase = Phase::Playing { slot, voice: id, test };
                        self.emit_state(ctx);
                    } else {
                        self.finish(ctx);
                    }
                }
            }
            Phase::Playing { slot, voice, test } => {
                let (voice, test) = (*voice, *test);
                let talk = if test { Talk::Mix } else { slot.talk };
                let done = self.player_for(test).map(|p| p.finished().contains(&voice)).unwrap_or(true);
                if done {
                    self.finish(ctx);
                } else if talk == Talk::Stop {
                    // Talking over the replay stops it (level of the last 50 ms).
                    let level = self.tap.as_ref().map_or(0.0, |t| t.level(self.rate as usize / 20));
                    if audio::to_db(level) > -30.0 {
                        if let Some(p) = self.player_for(test) {
                            p.stop(voice);
                        }
                        self.finish(ctx);
                    }
                }
            }
            Phase::Idle => {
                let mut ended = false;
                for p in [&mut self.player, &mut self.preview].into_iter().flatten() {
                    let done = p.finished();
                    ended |= self.replay_voice.is_some_and(|v| done.contains(&v));
                }
                if ended {
                    self.replay_voice = None;
                    self.emit_state(ctx);
                }
            }
        }
    }
}

/// Hotkey actions for the slots in `cfg`.
pub fn slot_actions(cfg: &WarpSettings) -> Vec<ActionInfo> {
    let mut v: Vec<ActionInfo> = cfg.slots.iter().map(|s| ActionInfo::new(ID, &format!("timewarp.hold.{}", s.id), &tr!("timewarp.time_warp_name_hold", name = s.name), true)).collect();
    v.push(ActionInfo::new(ID, "timewarp.replay", &tr!("timewarp.replay_what_i_just_said"), false));
    v.push(ActionInfo::new(ID, "timewarp.stop", &tr!("timewarp.stop_replay_action"), false));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech(rate: u32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| 0.3 * (i as f32 * 200.0 * std::f32::consts::TAU / rate as f32).sin()).collect()
    }

    #[test]
    fn render_modes() {
        let rate = 48_000;
        let x = speech(rate, 1.0);
        let keep = Slot { speed: 2.0, pitch: PitchMode::Keep, trim: false, ..Default::default() };
        let (y, r) = render(&x, rate, &keep);
        assert_eq!(r, 1.0);
        assert!((y.len() as f32 / rate as f32 - 0.5).abs() < 0.06);

        let tape = Slot { speed: 0.5, pitch: PitchMode::Tape, trim: false, ..Default::default() };
        let (y, r) = render(&x, rate, &tape);
        assert_eq!(r, 0.5);
        assert_eq!(y.len(), x.len());

        // Custom: 1.5x speed, +12 st: plays at 2x rate, stretched to 4/3 length first.
        let custom = Slot { speed: 1.5, pitch: PitchMode::Custom, semitones: 12.0, trim: false, ..Default::default() };
        let (y, r) = render(&x, rate, &custom);
        assert!((r - 2.0).abs() < 1e-6);
        let played_secs = y.len() as f64 / r / rate as f64;
        assert!((played_secs - 1.0 / 1.5).abs() < 0.06, "{played_secs}");

        let rev = Slot { speed: 1.0, reverse: true, trim: false, ..Default::default() };
        let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let (y, _) = render(&ramp, rate, &rev);
        assert!(y[1000] > y[40_000]);
    }

    #[test]
    fn hold_mutes_voice_then_plays_back_faster() {
        use ditto_host::DataDir;
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::at(dir.path().to_path_buf()).unwrap();
        let mut settings = json!({});
        let mut events = Vec::new();
        let mut reqs = Vec::new();
        let mut tw = TimeWarp::new();
        let mut buses = tw.buses();
        tw.on_engine_started(48_000);
        let node = &mut buses[0].1;
        node.prepare(48_000.0);
        let block = 480;
        let tone: Vec<f32> = (0..block).map(|i| 0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();

        let mut ctx = ModuleCtx::new(ID, &data, 48_000, &mut settings, &mut events, &mut reqs);
        tw.on_action("timewarp.hold.ff", true, &mut ctx);
        assert!(!node.voice_open(), "voice should be muted while held");
        for _ in 0..100 {
            node.observe(&tone, &tone); // one second of "speech"
        }
        tw.tick(&mut ctx);
        tw.on_action("timewarp.hold.ff", false, &mut ctx);
        // Wait for the worker thread to finish warping.
        for _ in 0..200 {
            tw.tick(&mut ctx);
            if matches!(tw.phase, Phase::Playing { .. }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(tw.phase, Phase::Playing { .. }));
        assert!(!node.voice_open(), "voice stays muted during playback in Mute mode");
        let mut played = 0;
        for _ in 0..200 {
            let mut out = vec![0.0; block];
            node.pre_chain(&mut vec![0.0; block]);
            if node.render(&mut out) {
                played += out.iter().filter(|s| s.abs() > 1e-4).count();
            }
            tw.tick(&mut ctx);
            if matches!(tw.phase, Phase::Idle) {
                break;
            }
        }
        // Fast-forward is 2x: one second comes back as about half a second.
        let secs = played as f32 / 48_000.0;
        assert!((0.4..0.62).contains(&secs), "played {secs}s");
        assert!(matches!(tw.phase, Phase::Idle));
        assert!(node.voice_open(), "voice comes back after playback");
    }

    /// Runs blocks until Time-Warp is idle again; returns seconds played on each bus.
    fn play_out(tw: &mut TimeWarp, buses: &mut [(BusInfo, Box<dyn Node>)], ctx: &mut ModuleCtx) -> (f32, f32) {
        let mut played = [0usize; 2];
        for _ in 0..600 {
            for (i, (_, node)) in buses.iter_mut().enumerate() {
                let mut out = vec![0.0; 480];
                node.pre_chain(&mut vec![0.0; 480]);
                if node.render(&mut out) {
                    played[i] += out.iter().filter(|s| s.abs() > 1e-4).count();
                }
            }
            tw.tick(ctx);
            if matches!(tw.phase, Phase::Idle) && played.iter().any(|&p| p > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        (played[0] as f32 / 48_000.0, played[1] as f32 / 48_000.0)
    }

    #[test]
    fn replay_uses_the_chosen_binding_and_tests_stay_private() {
        use ditto_host::DataDir;
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::at(dir.path().to_path_buf()).unwrap();
        let mut settings = json!({});
        let mut events = Vec::new();
        let mut reqs = Vec::new();
        let mut tw = TimeWarp::new();
        let mut buses = tw.buses();
        assert_eq!(buses[1].0.id, PREVIEW_BUS);
        assert!(!buses[1].0.default.to_mic, "tests never go to the mic");
        tw.on_engine_started(48_000);
        for (_, n) in buses.iter_mut() {
            n.prepare(48_000.0);
        }
        let tone: Vec<f32> = (0..480).map(|i| 0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
        let mut ctx = ModuleCtx::new(ID, &data, 48_000, &mut settings, &mut events, &mut reqs);
        for _ in 0..100 {
            buses[0].1.observe(&tone, &tone);
        }
        // Replay through Fast-forward (2x): one second comes back as about half.
        tw.call("set_replay_slot", json!({ "id": "ff" }), &mut ctx).unwrap();
        tw.call("replay", json!({}), &mut ctx).unwrap();
        let (mic, mine) = play_out(&mut tw, &mut buses, &mut ctx);
        assert!((0.4..0.62).contains(&mic), "replay played {mic}s");
        assert_eq!(mine, 0.0);

        // The test button: voice stays live and playback goes to the test bus only.
        tw.call("test", json!({ "id": "ff", "pressed": true }), &mut ctx).unwrap();
        assert!(buses[0].1.voice_open(), "a test doesn't mute the mic");
        for _ in 0..100 {
            buses[0].1.observe(&tone, &tone);
        }
        tw.tick(&mut ctx);
        tw.call("test", json!({ "id": "ff", "pressed": false }), &mut ctx).unwrap();
        let (mic, mine) = play_out(&mut tw, &mut buses, &mut ctx);
        assert_eq!(mic, 0.0, "a test never reaches the mic");
        assert!((0.4..0.62).contains(&mine), "test played {mine}s");
    }

    #[test]
    fn replays_can_be_stopped() {
        use ditto_host::DataDir;
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::at(dir.path().to_path_buf()).unwrap();
        let mut settings = json!({});
        let (mut events, mut reqs) = (Vec::new(), Vec::new());
        let mut tw = TimeWarp::new();
        let mut buses = tw.buses();
        tw.on_engine_started(48_000);
        for (_, n) in buses.iter_mut() {
            n.prepare(48_000.0);
        }
        let tone: Vec<f32> = (0..480).map(|i| 0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
        let mut ctx = ModuleCtx::new(ID, &data, 48_000, &mut settings, &mut events, &mut reqs);
        for _ in 0..200 {
            buses[0].1.observe(&tone, &tone);
        }
        // Loudness of the next `blocks` blocks on the Time-Warp channel.
        let mut run = |tw: &mut TimeWarp, ctx: &mut ModuleCtx, blocks: usize| {
            let mut loud = 0usize;
            for _ in 0..blocks {
                let mut out = vec![0.0; 480];
                buses[0].1.pre_chain(&mut vec![0.0; 480]);
                if buses[0].1.render(&mut out) {
                    loud += out.iter().filter(|s| s.abs() > 1e-4).count();
                }
                tw.tick(ctx);
            }
            loud
        };

        // As said: playing, then the Stop command silences it.
        tw.call("replay", json!({}), &mut ctx).unwrap();
        assert!(tw.stoppable());
        assert!(run(&mut tw, &mut ctx, 10) > 0);
        tw.call("stop", json!({}), &mut ctx).unwrap();
        assert!(!tw.stoppable());
        run(&mut tw, &mut ctx, 2);
        assert_eq!(run(&mut tw, &mut ctx, 20), 0, "silent after stop");

        // The replay key a second time stops it too.
        tw.call("replay", json!({}), &mut ctx).unwrap();
        run(&mut tw, &mut ctx, 5);
        tw.on_action("timewarp.replay", true, &mut ctx);
        assert!(!tw.stoppable());

        // Left alone, it ends by itself and stops being stoppable.
        tw.call("replay", json!({}), &mut ctx).unwrap();
        run(&mut tw, &mut ctx, 400);
        assert!(!tw.stoppable(), "finished replays are forgotten");
    }

    #[test]
    fn silent_hold_renders_nothing() {
        let (y, _) = render(&vec![0.0; 48_000], 48_000, &Slot::default());
        assert!(y.is_empty());
    }
}
