//! Voice Library: record, title, find and play clips of your own voice,
//! build sentences word by word, and keep a soundboard of pads.
//!
//! Clips live in `<data>/library`: `index.json` plus one WAV per take in
//! `clips/`. Each clip (a title such as "hello") can hold several takes.

pub mod search;
pub mod triggers;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use ditto_engine::graph::db_to_gain;
use ditto_engine::{BusState, Node};
use ditto_host::storage::{load_json, save_json};
use ditto_host::{ActionInfo, BusInfo, HostRequest, Module, ModuleCtx, PREVIEW_BUS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audio::{self, Player, Samples, Tap, TapControl, Voice};
use crate::speech::{self, Speech};
use crate::Both;
use search::{normalize, Doc};
use ditto_strings::tr;

pub const ID: &str = "library";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Word,
    Phrase,
    Sound,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Take {
    /// Path relative to the library folder, e.g. `clips/abc-1.wav`.
    pub file: String,
    pub ms: u32,
    pub rate: u32,
    pub created: u64,
    /// 48 waveform bars for drawing (of the part that plays).
    pub peaks: Vec<u8>,
    /// Plays only this part of the file, in ms (start, end). The file itself
    /// is never cut, so the trim can be changed or undone any time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<[u32; 2]>,
    /// What auto-trim picked when it was recorded, for "Reset".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_trim: Option<[u32; 2]>,
    /// Length of the whole file in ms; 0 means the same as `ms`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub file_ms: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Take {
    pub fn file_ms(&self) -> u32 {
        if self.file_ms == 0 { self.ms } else { self.file_ms }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Clip {
    pub id: String,
    pub title: String,
    /// True until the user (or transcription) gives it a real title.
    pub needs_title: bool,
    /// What was said, from transcription.
    pub text: String,
    pub kind: Kind,
    pub tags: Vec<String>,
    /// neutral, question, emphatic… (free text).
    pub delivery: Option<String>,
    /// Saying this phrase plays the clip (needs speech recognition).
    pub trigger: Option<String>,
    /// Old single-soundboard pad slot. Read once to move pads into a
    /// collection; never written any more.
    #[serde(default, skip_serializing)]
    pub pad: Option<u32>,
    /// Has its own "Play" hotkey action even when it's on no pad.
    #[serde(default)]
    pub action: bool,
    pub gain_db: f32,
    /// Play through the voice effects instead of straight to the mix.
    pub through_fx: bool,
    pub favorite: bool,
    pub takes: Vec<Take>,
    pub best: usize,
    pub plays: u32,
    pub last_played: u64,
    pub created: u64,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            needs_title: false,
            text: String::new(),
            kind: Kind::Word,
            tags: Vec::new(),
            delivery: None,
            trigger: None,
            pad: None,
            action: false,
            gain_db: 0.0,
            through_fx: false,
            favorite: false,
            takes: Vec::new(),
            best: 0,
            plays: 0,
            last_played: 0,
            created: 0,
        }
    }
}

impl Clip {
    fn best_take(&self) -> Option<&Take> {
        self.takes.get(self.best).or(self.takes.first())
    }

    fn doc(&self) -> Doc {
        let tags = self.tags.join(" ");
        Doc::new(&self.title, &[&self.text, &tags, self.trigger.as_deref().unwrap_or(""), self.delivery.as_deref().unwrap_or("")])
    }
}

/// A user-made group of clips with its own soundboard of pads.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Collection {
    pub id: String,
    pub name: String,
    /// Clip ids, in the order they were added.
    pub clips: Vec<String>,
    /// Pad number (from 1) -> clip id. Every pad clip is also in `clips`.
    pub pads: BTreeMap<u32, String>,
    /// Clip id -> pad colour (one of [`PAD_COLORS`]); it follows the clip
    /// when its pad is moved.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
    /// Page number (from 0) -> name, for pages given one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub page_names: BTreeMap<u32, String>,
}

/// The colours a pad can have (the UI maps each to a swatch).
pub const PAD_COLORS: &[&str] = &["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"];

#[derive(Serialize, Deserialize, Default)]
struct Index {
    version: u32,
    clips: Vec<Clip>,
    #[serde(default)]
    collections: Vec<Collection>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TakeMode {
    /// Always the take marked best.
    #[default]
    Best,
    /// Cycle through takes so repeated words sound less robotic.
    Rotate,
    /// A random take each time (never the same one twice in a row).
    Random,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LibSettings {
    /// Record the processed voice (with effects) instead of the clean mic.
    pub record_processed: bool,
    /// Audio kept from just before the record key, so first syllables survive.
    pub preroll_ms: u32,
    pub auto_trim: bool,
    pub normalize: bool,
    /// Loudness of speech after normalizing (dBFS RMS).
    pub target_db: f32,
    /// A recording with an existing title becomes another take of that clip.
    pub merge_takes: bool,
    pub take_mode: TakeMode,
    pub gap_ms: f32,
    pub crossfade_ms: f32,
    pub clip_that_secs: f32,
    /// After a hotkey recording, pop up a box to type its title (only when
    /// speech recognition can't name it).
    pub ask_title: bool,
    /// Name new recordings automatically with local speech recognition.
    pub transcribe: bool,
    pub whisper_model: String,
    /// Listen to the mic and play clips whose trigger phrase you say.
    pub triggers: bool,
}

impl Default for LibSettings {
    fn default() -> Self {
        Self {
            record_processed: false,
            preroll_ms: 250,
            auto_trim: true,
            normalize: true,
            target_db: -20.0,
            merge_takes: true,
            take_mode: TakeMode::Best,
            gap_ms: 40.0,
            crossfade_ms: 12.0,
            clip_that_secs: 10.0,
            ask_title: true,
            transcribe: true,
            whisper_model: "base.en".into(),
            triggers: false,
        }
    }
}

/// Decoded takes, resampled to the engine rate, kept within a memory budget.
struct Cache {
    map: HashMap<String, (Samples, u64)>,
    total: usize,
    clock: u64,
    budget: usize,
}

impl Cache {
    fn new() -> Self {
        // ~32 MB of audio.
        Self { map: HashMap::new(), total: 0, clock: 0, budget: 8 << 20 }
    }

    /// The take's audio at `rate`, cut to its trim (with short fades).
    fn take(&mut self, root: &Path, take: &Take, rate: u32) -> Result<Samples> {
        let Some([a, b]) = take.trim else { return self.get(root, &take.file, rate) };
        let key = format!("{}#{a}-{b}", take.file);
        self.clock += 1;
        if let Some((s, used)) = self.map.get_mut(&key) {
            *used = self.clock;
            return Ok(s.clone());
        }
        let full = self.get(root, &take.file, rate)?;
        let at = |ms: u32| ((ms as u64 * rate as u64 / 1000) as usize).min(full.len());
        let (a, b) = (at(a), at(b));
        let mut v = full[a..b.max(a)].to_vec();
        audio::edge_fades(&mut v, rate);
        let s: Samples = std::sync::Arc::new(v);
        self.insert(key, s.clone());
        Ok(s)
    }

    fn insert(&mut self, key: String, s: Samples) {
        self.total += s.len();
        self.map.insert(key, (s, self.clock));
        while self.total > self.budget && self.map.len() > 1 {
            let oldest = self.map.iter().min_by_key(|(_, (_, u))| *u).map(|(k, _)| k.clone()).unwrap();
            if let Some((s, _)) = self.map.remove(&oldest) {
                self.total -= s.len();
            }
        }
    }

    fn get(&mut self, root: &Path, file: &str, rate: u32) -> Result<Samples> {
        self.clock += 1;
        if let Some((s, used)) = self.map.get_mut(file) {
            *used = self.clock;
            return Ok(s.clone());
        }
        let (x, from) = audio::read_audio(&root.join(file))?;
        let s: Samples = std::sync::Arc::new(audio::resample(&x, from, rate));
        self.insert(file.to_string(), s.clone());
        Ok(s)
    }

    /// Drops a file and any trimmed views of it.
    fn forget(&mut self, file: &str) {
        let trimmed = format!("{file}#");
        let keys: Vec<String> = self.map.keys().filter(|k| k.as_str() == file || k.starts_with(&trimmed)).cloned().collect();
        for k in keys {
            if let Some((s, _)) = self.map.remove(&k) {
                self.total -= s.len();
            }
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.total = 0;
    }
}

struct Recording {
    title: Option<String>,
    from_hotkey: bool,
}

pub struct Library {
    root: PathBuf,
    clips: Vec<Clip>,
    collections: Vec<Collection>,
    docs: Vec<Doc>,
    by_title: HashMap<String, Vec<usize>>,
    rate: u32,
    player: Option<Player>,
    preview: Option<Player>,
    tap: Option<Tap>,
    tap_ctl: Option<TapControl>,
    cache: Cache,
    next_voice: u64,
    playing: HashMap<u64, String>,
    /// Voice id -> (length in samples, on the preview player).
    voice_meta: HashMap<u64, (usize, bool)>,
    playing_changed: bool,
    now_tick: u32,
    rec: Option<Recording>,
    rec_tick: u32,
    /// A file picker that's open, and the collection its files go into.
    imports: Option<(Receiver<Vec<PathBuf>>, Option<String>)>,
    counter: u64,
    rotate: HashMap<String, usize>,
    speech: Option<Speech>,
    models_dir: PathBuf,
    download: Option<Receiver<speech::Progress>>,
    last_progress: Option<speech::Progress>,
    /// Clips waiting for a transcript; true = ask for a title if none is heard.
    awaiting: HashMap<String, bool>,
    speech_error_shown: bool,
    vad: triggers::Vad,
    /// A trigger utterance is being transcribed (only one at a time).
    trigger_busy: bool,
    trigger_seq: u64,
    /// The trigger key is held: the tap total when it went down. The voice
    /// is kept off the mic meanwhile, and what you say is checked on release.
    trigger_hold: Option<u64>,
    last_fired: HashMap<String, std::time::Instant>,
    last_tick: Option<std::time::Instant>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn arg<T: for<'de> Deserialize<'de>>(args: &Value, key: &str) -> Result<T> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| anyhow!(tr!("library.bad_argument_key_error", key = key, error = e)))
}

fn opt<T: for<'de> Deserialize<'de>>(args: &Value, key: &str) -> Option<T> {
    args.get(key).and_then(|v| serde_json::from_value(v.clone()).ok())
}

impl Library {
    /// Opens (or creates) the library in `<data>/library`; speech models are
    /// kept in `models_dir`.
    pub fn open(root: PathBuf) -> Self {
        let models_dir = root.parent().map(|p| p.join("models").join("whisper")).unwrap_or_else(|| root.join("models"));
        Self::open_with_models(root, models_dir)
    }

    pub fn open_with_models(root: PathBuf, models_dir: PathBuf) -> Self {
        let index: Index = load_json(&root.join("index.json"));
        let mut lib = Self {
            root,
            clips: index.clips,
            collections: index.collections,
            docs: Vec::new(),
            by_title: HashMap::new(),
            rate: 48_000,
            player: None,
            preview: None,
            tap: None,
            tap_ctl: None,
            cache: Cache::new(),
            next_voice: 1,
            playing: HashMap::new(),
            voice_meta: HashMap::new(),
            playing_changed: false,
            now_tick: 0,
            rec: None,
            rec_tick: 0,
            imports: None,
            counter: 0,
            rotate: HashMap::new(),
            speech: None,
            models_dir,
            download: None,
            last_progress: None,
            awaiting: HashMap::new(),
            speech_error_shown: false,
            vad: triggers::Vad::default(),
            trigger_busy: false,
            trigger_seq: 0,
            trigger_hold: None,
            last_fired: HashMap::new(),
            last_tick: None,
        };
        lib.migrate_pads();
        lib.reindex();
        lib
    }

    fn reindex(&mut self) {
        self.docs = self.clips.iter().map(Clip::doc).collect();
        self.by_title.clear();
        for (i, c) in self.clips.iter().enumerate() {
            if !c.needs_title {
                self.by_title.entry(normalize(&c.title)).or_default().push(i);
            }
        }
    }

    fn save(&self) -> Result<()> {
        save_json(&self.root.join("index.json"), &Index { version: 2, clips: self.clips.clone(), collections: self.collections.clone() })
    }

    fn changed(&mut self, ctx: &mut ModuleCtx) -> Result<()> {
        self.reindex();
        self.save()?;
        ctx.emit("changed", Value::Null);
        Ok(())
    }

    fn cfg(ctx: &ModuleCtx) -> LibSettings {
        serde_json::from_value(ctx.settings.clone()).unwrap_or_default()
    }

    fn find(&self, id: &str) -> Result<usize> {
        self.clips.iter().position(|c| c.id == id).ok_or_else(|| anyhow!(tr!("library.no_clip_id", id = id)))
    }

    fn new_id(&mut self) -> String {
        self.counter += 1;
        format!("{:x}{:02x}", now_ms(), self.counter % 256)
    }

    fn next_title(&self, prefix: &str) -> String {
        let used: Vec<u32> = self.clips.iter().filter_map(|c| c.title.strip_prefix(prefix)?.trim().parse().ok()).collect();
        let n = used.iter().max().copied().unwrap_or(0) + 1;
        format!("{prefix} {n}")
    }

    /// The model in use: the chosen one, or else any installed one, so a
    /// freshly downloaded model works without also having to pick it.
    fn model_name(&self, cfg: &LibSettings) -> Option<String> {
        let installed = |n: &str| speech::model_path(&self.models_dir, n).exists();
        if installed(&cfg.whisper_model) {
            return Some(cfg.whisper_model.clone());
        }
        speech::MODELS.iter().map(|m| m.name).find(|n| installed(n)).map(str::to_string)
    }

    fn model_file(&self, cfg: &LibSettings) -> Option<PathBuf> {
        self.model_name(cfg).map(|n| speech::model_path(&self.models_dir, &n))
    }

    /// Queues clip `i` for transcription. Returns false if speech recognition
    /// is off or no model is installed.
    fn queue_transcription(&mut self, i: usize, samples: Vec<f32>, rate: u32, ask: bool, cfg: &LibSettings) -> bool {
        if !cfg.transcribe {
            return false;
        }
        let Some(model) = self.model_file(cfg) else { return false };
        let id = self.clips[i].id.clone();
        self.awaiting.insert(id.clone(), ask);
        self.speech.get_or_insert_with(Speech::new).submit(speech::Job { key: id, samples, rate, prompt: None }, model);
        true
    }

    fn speech_status(&self, cfg: &LibSettings) -> Value {
        json!({
            "transcribe": cfg.transcribe,
            "selected": self.model_name(cfg).unwrap_or_else(|| cfg.whisper_model.clone()),
            "models": speech::MODELS.iter().map(|m| json!({ "name": m.name, "size_mb": m.size_mb, "note": m.note(), "installed": speech::model_path(&self.models_dir, m.name).exists() })).collect::<Vec<_>>(),
            "downloading": self.last_progress.as_ref().filter(|p| !p.finished),
            "pending": self.speech.as_ref().map_or(0, Speech::pending),
            "untitled": self.clips.iter().filter(|c| c.needs_title).count(),
        })
    }

    fn trigger_list(&self) -> Vec<(String, String)> {
        self.clips.iter().filter_map(|c| Some((c.id.clone(), c.trigger.clone()?))).collect()
    }

    /// Cuts the mic into utterances and sends them to speech recognition.
    fn listen_for_triggers(&mut self, ctx: &mut ModuleCtx) {
        let now = std::time::Instant::now();
        let dt = self.last_tick.map_or(50.0, |t| (now - t).as_secs_f32() * 1000.0).clamp(1.0, 500.0);
        self.last_tick = Some(now);
        let cfg = Self::cfg(ctx);
        // Keep the tap's source in step with the setting, so pre-roll and
        // trigger listening hear the same thing recordings will.
        if let Some(ctl) = &self.tap_ctl {
            ctl.processed.store(cfg.record_processed, Ordering::Relaxed);
        }
        if !cfg.triggers || self.rec.is_some() || self.trigger_hold.is_some() {
            self.vad.reset();
            return;
        }
        let Some(tap) = &self.tap else { return };
        let level = tap.level((self.rate as f32 * dt / 1000.0) as usize);
        let total = tap.total;
        let debug = std::env::var_os("DITTO_DEBUG_TRIGGERS").is_some();
        let Some(seg) = self.vad.feed(level, dt, total, self.rate) else { return };
        if debug {
            eprintln!("[triggers] utterance {:.2}s busy={}", (seg.end - seg.start) as f32 / self.rate as f32, self.trigger_busy);
        }
        // Busy with the last one: drop this rather than build a backlog.
        if self.trigger_busy {
            return;
        }
        let list = self.trigger_list();
        let Some(model) = self.model_file(&cfg) else { return };
        if list.is_empty() {
            return;
        }
        let n = (total - seg.start) as usize;
        let Some(tap) = &mut self.tap else { return };
        let mut samples = tap.last(n);
        samples.truncate(((seg.end - seg.start) as usize).min(samples.len()));
        self.submit_trigger(samples, &list, model);
    }

    fn submit_trigger(&mut self, samples: Vec<f32>, list: &[(String, String)], model: PathBuf) {
        self.trigger_seq += 1;
        self.trigger_busy = true;
        let prompt = triggers::prompt(list);
        self.speech.get_or_insert_with(Speech::new).submit(speech::Job { key: format!("trigger:{}", self.trigger_seq), samples, rate: self.rate, prompt }, model);
    }

    /// Trigger key down: keep the voice off the mic and start listening.
    fn trigger_hold_start(&mut self) {
        let (Some(tap), Some(ctl)) = (&mut self.tap, &self.tap_ctl) else { return };
        ctl.off_mic.store(true, Ordering::Relaxed);
        tap.drain();
        self.trigger_hold = Some(tap.total);
        self.vad.reset();
    }

    /// Trigger key up: the mic opens again; returns what was said meanwhile
    /// (plus a little pre-roll), or None if it was too short to be a phrase.
    fn trigger_hold_take(&mut self) -> Option<Vec<f32>> {
        if let Some(ctl) = &self.tap_ctl {
            ctl.off_mic.store(false, Ordering::Relaxed);
        }
        let start = self.trigger_hold.take()?;
        let tap = self.tap.as_mut()?;
        tap.drain();
        let pre = (triggers::PREROLL_SECS * self.rate as f32) as u64;
        let n = (tap.total - start.saturating_sub(pre)) as usize;
        let n = n.min((triggers::MAX_HOLD_SECS * self.rate as f32) as usize);
        (n as f32 >= 0.25 * self.rate as f32).then(|| tap.last(n))
    }

    fn trigger_hold_end(&mut self, ctx: &mut ModuleCtx) {
        let Some(samples) = self.trigger_hold_take() else { return };
        let list = self.trigger_list();
        if list.is_empty() {
            ctx.toast(tr!("library.no_trigger_phrases_yet"));
            return;
        }
        let Some(model) = self.model_file(&Self::cfg(ctx)) else {
            ctx.toast(tr!("library.download_speech_model_first"));
            return;
        };
        self.submit_trigger(samples, &list, model);
    }

    fn fire_triggers(&mut self, text: &str, ctx: &mut ModuleCtx) {
        let cfg = Self::cfg(ctx);
        let hits = triggers::find(text, &self.trigger_list());
        if std::env::var_os("DITTO_DEBUG_TRIGGERS").is_some() {
            eprintln!("[triggers] heard {text:?} -> {hits:?}");
        }
        for id in hits {
            // The same clip can't retrigger for a couple of seconds.
            if self.last_fired.get(&id).is_some_and(|t| t.elapsed().as_secs_f32() < 2.0) {
                continue;
            }
            let Ok(i) = self.find(&id) else { continue };
            if self.play(i, None, false, &cfg).is_ok() {
                self.last_fired.insert(id.clone(), std::time::Instant::now());
                ctx.emit("triggered", json!({ "id": id, "title": self.clips[i].title, "heard": text }));
            }
        }
    }

    fn apply_transcript(&mut self, key: &str, text: Result<String>, ctx: &mut ModuleCtx) {
        let ask = self.awaiting.remove(key).unwrap_or(false);
        let Ok(i) = self.find(key) else { return };
        match text {
            Ok(text) => {
                self.clips[i].text = text.clone();
                let mut named = None;
                if self.clips[i].needs_title {
                    if let Some(t) = ditto_whisper::clean_title(&text) {
                        self.clips[i].title = t.clone();
                        self.clips[i].needs_title = false;
                        self.clips[i].kind = if search::words(&t).len() > 1 { Kind::Phrase } else { Kind::Word };
                        named = Some(t);
                    }
                }
                let j = self.merge_same_title(i);
                let id = self.clips[j].id.clone();
                let _ = self.changed(ctx);
                match named {
                    Some(t) => {
                        if ask {
                            let c = &self.clips[j];
                            ctx.toast(if c.takes.len() > 1 { tr!("library.heard_title_take", title = t, n = c.takes.len()) } else { tr!("library.heard_title", title = t) });
                        }
                        ctx.emit("transcribed", json!({ "id": id, "title": t, "from": key }));
                    }
                    None if ask && self.clips[j].needs_title => ctx.emit_global("overlay:open", json!({ "mode": "title", "clip": id })),
                    None => {}
                }
            }
            Err(e) => {
                if !self.speech_error_shown {
                    self.speech_error_shown = true;
                    ctx.toast(tr!("library.speech_recognition_error", error = e));
                }
                if ask {
                    ctx.emit_global("overlay:open", json!({ "mode": "title", "clip": key }));
                }
            }
        }
    }

    /// The best clip for an exact (normalized) title.
    fn lookup(&self, phrase: &str) -> Option<usize> {
        let list = self.by_title.get(phrase)?;
        list.iter().copied().max_by_key(|&i| {
            let c = &self.clips[i];
            (c.favorite, c.takes.len(), c.plays)
        })
    }

    pub fn view(&self, i: usize) -> Value {
        let c = &self.clips[i];
        let t = c.best_take();
        json!({
            "id": c.id, "title": c.title, "needs_title": c.needs_title, "text": c.text, "kind": c.kind,
            "tags": c.tags, "delivery": c.delivery, "trigger": c.trigger,
            "collections": self.collections.iter().filter(|k| k.clips.contains(&c.id)).map(|k| &k.id).collect::<Vec<_>>(),
            "on_pad": self.on_any_pad(&c.id),
            "gain_db": c.gain_db, "through_fx": c.through_fx, "favorite": c.favorite,
            "takes": c.takes.len(), "best": c.best, "ms": t.map_or(0, |t| t.ms), "peaks": t.map(|t| t.peaks.clone()).unwrap_or_default(),
            "plays": c.plays, "created": c.created,
            "playing": self.playing.values().any(|id| *id == c.id),
        })
    }

    // -------------------------------------------------------- browsing

    fn list(&self, args: &Value) -> Value {
        let query: String = opt(args, "query").unwrap_or_default();
        let filter: String = opt(args, "filter").unwrap_or_else(|| "all".into());
        let tag: Option<String> = opt(args, "tag");
        let delivery: Option<String> = opt(args, "delivery");
        let sort: String = opt(args, "sort").unwrap_or_else(|| "recent".into());
        let limit: usize = opt(args, "limit").unwrap_or(200);
        let offset: usize = opt(args, "offset").unwrap_or(0);

        let qw = search::words(&query);
        let qn = normalize(&query);
        let mut hits: Vec<(u32, usize)> = Vec::new();
        for (i, c) in self.clips.iter().enumerate() {
            let keep = match filter.as_str() {
                "word" => c.kind == Kind::Word,
                "phrase" => c.kind == Kind::Phrase,
                "sound" => c.kind == Kind::Sound,
                "untitled" => c.needs_title,
                "favorites" => c.favorite,
                "pads" => self.on_any_pad(&c.id),
                f if f.starts_with("col:") => self.collections.iter().any(|k| k.id == f[4..] && k.clips.contains(&c.id)),
                _ => true,
            };
            if !keep || tag.as_ref().is_some_and(|t| !c.tags.contains(t)) || delivery.as_ref().is_some_and(|d| c.delivery.as_ref() != Some(d)) {
                continue;
            }
            if let Some(s) = search::score(&qw, &qn, &self.docs[i]) {
                hits.push((s, i));
            }
        }
        if !qw.is_empty() {
            hits.sort_by(|a, b| b.0.cmp(&a.0).then(self.clips[b.1].plays.cmp(&self.clips[a.1].plays)));
        } else {
            match sort.as_str() {
                "az" => hits.sort_by_key(|h| normalize(&self.clips[h.1].title)),
                "plays" => hits.sort_by(|a, b| self.clips[b.1].plays.cmp(&self.clips[a.1].plays)),
                "pad" => hits.sort_by_key(|h| self.pad_of(&filter, &self.clips[h.1].id).unwrap_or(u32::MAX)),
                _ => hits.sort_by(|a, b| self.clips[b.1].created.cmp(&self.clips[a.1].created).then(b.1.cmp(&a.1))),
            }
        }
        let total = hits.len();
        let items: Vec<Value> = hits.into_iter().skip(offset).take(limit).map(|(_, i)| self.view(i)).collect();
        json!({ "total": total, "items": items })
    }

    fn facets(&self) -> Value {
        let mut tags: HashMap<&str, usize> = HashMap::new();
        let mut deliveries: HashMap<&str, usize> = HashMap::new();
        let (mut words, mut phrases, mut sounds, mut untitled, mut favs, mut pads) = (0, 0, 0, 0, 0, 0);
        let mut ms = 0u64;
        let mut takes = 0usize;
        for c in &self.clips {
            match c.kind {
                Kind::Word => words += 1,
                Kind::Phrase => phrases += 1,
                Kind::Sound => sounds += 1,
            }
            untitled += usize::from(c.needs_title);
            favs += usize::from(c.favorite);
            pads += usize::from(self.on_any_pad(&c.id));
            for t in &c.tags {
                *tags.entry(t).or_default() += 1;
            }
            if let Some(d) = &c.delivery {
                *deliveries.entry(d).or_default() += 1;
            }
            takes += c.takes.len();
            ms += c.takes.iter().map(|t| t.ms as u64).sum::<u64>();
        }
        let mut tags: Vec<_> = tags.into_iter().collect();
        tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut deliveries: Vec<_> = deliveries.into_iter().collect();
        deliveries.sort_by(|a, b| b.1.cmp(&a.1));
        json!({
            "total": self.clips.len(), "takes": takes, "ms": ms,
            "filters": { "all": self.clips.len(), "word": words, "phrase": phrases, "sound": sounds, "untitled": untitled, "favorites": favs, "pads": pads },
            "tags": tags, "deliveries": deliveries,
        })
    }

    // -------------------------------------------------------- recording

    fn record_start(&mut self, title: Option<String>, from_hotkey: bool, ctx: &mut ModuleCtx) -> Result<()> {
        let cfg = Self::cfg(ctx);
        let (tap, ctl) = match (&mut self.tap, &self.tap_ctl) {
            (Some(t), Some(c)) => (t, c),
            _ => bail!(tr!("library.audio_isnt_running")),
        };
        ctl.processed.store(cfg.record_processed, Ordering::Relaxed);
        tap.start_take(self.rate as usize * cfg.preroll_ms as usize / 1000);
        self.rec = Some(Recording { title: title.filter(|t| !t.trim().is_empty()), from_hotkey });
        ctx.emit("recording", json!({ "on": true, "title": self.rec.as_ref().unwrap().title }));
        Ok(())
    }

    fn record_cancel(&mut self, ctx: &mut ModuleCtx) {
        if let Some(t) = &mut self.tap {
            t.stop_take();
        }
        if self.rec.take().is_some() {
            ctx.emit("recording", json!({ "on": false }));
        }
    }

    /// Stops recording and saves the take. Returns the clip index.
    fn record_stop(&mut self, ctx: &mut ModuleCtx) -> Result<usize> {
        let rec = self.rec.take().ok_or_else(|| anyhow!(tr!("library.not_recording")))?;
        ctx.emit("recording", json!({ "on": false }));
        let raw = self.tap.as_mut().and_then(Tap::stop_take).unwrap_or_default();
        let cfg = Self::cfg(ctx);
        // Auto-trim only marks the part to play: the file keeps up to a second
        // either side, so the trim editor can widen it again.
        let (mut x, trim) = if cfg.auto_trim {
            let r = audio::voiced_range(&raw, self.rate).filter(|r| r.len() >= self.rate as usize / 12).ok_or_else(|| anyhow!(tr!("library.didnt_hear_anything_so_nothing")))?;
            let keep = r.start.saturating_sub(self.rate as usize)..(r.end + self.rate as usize).min(raw.len());
            let trim = (r.start - keep.start)..(r.end - keep.start);
            (raw[keep].to_vec(), Some(trim))
        } else {
            (raw, None)
        };
        if x.len() < self.rate as usize / 20 {
            bail!(tr!("library.too_short_to_save"));
        }
        if cfg.normalize {
            audio::normalize(&mut x, self.rate, cfg.target_db);
        }
        let i = self.add_take_trimmed(rec.title.as_deref(), &x, self.rate, None, &cfg, trim.clone())?;
        let x = match trim {
            Some(r) => x[r].to_vec(),
            None => x,
        };
        self.changed(ctx)?;
        let v = self.view(i);
        ctx.emit("recorded", v.clone());
        let needs_title = self.clips[i].needs_title;
        let queued = self.queue_transcription(i, x, self.rate, rec.from_hotkey && cfg.ask_title, &cfg);
        if rec.from_hotkey {
            let c = &self.clips[i];
            if needs_title && queued {
                ctx.toast(tr!("library.saved_listening_for_what_you"));
            } else {
                ctx.toast(if c.takes.len() > 1 { tr!("library.saved_take_of_title", n = c.takes.len(), title = c.title) } else { tr!("library.saved_title", title = c.title) });
            }
            if needs_title && !queued && cfg.ask_title {
                ctx.emit_global("overlay:open", json!({ "mode": "title", "clip": c.id }));
            }
        }
        Ok(i)
    }

    /// Saves audio as a take: of the clip with the same title, or of a new clip.
    fn add_take(&mut self, title: Option<&str>, x: &[f32], rate: u32, kind: Option<Kind>, cfg: &LibSettings) -> Result<usize> {
        self.add_take_trimmed(title, x, rate, kind, cfg, None)
    }

    /// Like [`Self::add_take`], playing only the `trim` range (in samples) of `x`.
    fn add_take_trimmed(&mut self, title: Option<&str>, x: &[f32], rate: u32, kind: Option<Kind>, cfg: &LibSettings, trim: Option<std::ops::Range<usize>>) -> Result<usize> {
        let norm = title.map(normalize).filter(|t| !t.is_empty());
        let existing = norm.as_ref().filter(|_| cfg.merge_takes).and_then(|n| self.by_title.get(n)).and_then(|v| v.first().copied());
        let i = match existing {
            Some(i) => i,
            None => {
                let id = self.new_id();
                let (title, needs_title) = match title.map(str::trim).filter(|t| !t.is_empty()) {
                    Some(t) => (t.to_string(), false),
                    None => (self.next_title("Untitled"), true),
                };
                let words = search::words(&title).len();
                let kind = kind.unwrap_or(if words <= 1 || needs_title { Kind::Word } else { Kind::Phrase });
                self.clips.push(Clip { id, title, needs_title, kind, created: now(), ..Default::default() });
                let i = self.clips.len() - 1;
                if !needs_title {
                    self.by_title.entry(norm.clone().unwrap()).or_default().push(i);
                }
                i
            }
        };
        let n = self.clips[i].takes.len() + 1;
        let file = format!("clips/{}-{}.wav", self.clips[i].id, n);
        audio::write_wav(&self.root.join(&file), x, rate)?;
        let ms = |n: usize| (n as u64 * 1000 / rate as u64) as u32;
        let mut take = Take { file, ms: ms(x.len()), rate, created: now(), peaks: audio::peaks(x, 48), ..Default::default() };
        if let Some(r) = trim {
            let t = [ms(r.start), ms(r.end)];
            take.file_ms = take.ms;
            take.ms = t[1] - t[0];
            take.peaks = audio::peaks(&x[r], 48);
            take.trim = Some(t);
            take.auto_trim = Some(t);
        }
        self.clips[i].takes.push(take);
        Ok(i)
    }

    fn clip_that(&mut self, ctx: &mut ModuleCtx) -> Result<usize> {
        let cfg = Self::cfg(ctx);
        let n = (cfg.clip_that_secs * self.rate as f32) as usize;
        let raw = self.tap.as_mut().ok_or_else(|| anyhow!(tr!("library.audio_isnt_running")))?.last(n);
        let mut x = audio::trim(&raw, self.rate).ok_or_else(|| anyhow!(tr!("library.nothing_to_clip_its_been")))?;
        if cfg.normalize {
            audio::normalize(&mut x, self.rate, cfg.target_db);
        }
        let title = self.next_title("Clip");
        let i = self.add_take(Some(&title), &x, self.rate, Some(Kind::Phrase), &LibSettings { merge_takes: false, ..cfg })?;
        self.clips[i].needs_title = true;
        self.changed(ctx)?;
        ctx.toast(tr!("library.saved_last_clip_that_secs", clip_that_secs = format!("{:.0}", cfg.clip_that_secs), title = self.clips[i].title));
        Ok(i)
    }

    /// Imports audio files as clips, adding them to collection `into` if given.
    fn import(&mut self, paths: Vec<PathBuf>, kind: Option<Kind>, into: Option<&str>, ctx: &mut ModuleCtx) -> Result<usize> {
        if let Some(id) = into {
            self.col(id)?;
        }
        let cfg = Self::cfg(ctx);
        let cfg = LibSettings { merge_takes: true, ..cfg };
        let mut n = 0;
        let mut failed = Vec::new();
        for p in paths {
            match audio::read_audio(&p) {
                Ok((x, rate)) => {
                    let mut x = audio::trim(&x, rate).unwrap_or(x);
                    if x.is_empty() {
                        continue;
                    }
                    if cfg.normalize {
                        audio::normalize(&mut x, rate, cfg.target_db);
                    }
                    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Imported");
                    let title = stem.replace(['_', '-'], " ");
                    let title = title.trim().trim_end_matches(char::is_numeric).trim();
                    let title = if title.is_empty() { stem } else { title };
                    let words = search::words(title).len();
                    let k = kind.unwrap_or(if words <= 1 { Kind::Word } else { Kind::Phrase });
                    let i = self.add_take(Some(title), &x, rate, Some(k), &cfg)?;
                    if kind.is_none() && self.clips[i].takes.len() == 1 && x.len() as f32 / rate as f32 > 2.5 {
                        self.clips[i].kind = Kind::Sound;
                    }
                    if let Some(id) = into {
                        let clip = self.clips[i].id.clone();
                        let k = self.col(id)?;
                        if !k.clips.contains(&clip) {
                            k.clips.push(clip);
                        }
                    }
                    n += 1;
                }
                Err(_) => failed.push(p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()),
            }
        }
        self.changed(ctx)?;
        if failed.is_empty() {
            ctx.toast(tr!("library.imported_files", count = n));
        } else {
            ctx.toast(tr!("library.imported_count_couldnt_read_value", count = n, value = failed.join(", ")));
        }
        Ok(n)
    }

    // -------------------------------------------------------- playback

    fn pick_take(&mut self, i: usize, take: Option<usize>, cfg: &LibSettings) -> Result<Take> {
        let c = &self.clips[i];
        if c.takes.is_empty() {
            bail!(tr!("library.title_has_no_audio", title = c.title));
        }
        let t = match (take, cfg.take_mode) {
            (Some(t), _) => t.min(c.takes.len() - 1),
            (None, TakeMode::Best) => c.best.min(c.takes.len() - 1),
            (None, TakeMode::Rotate) => {
                let r = self.rotate.entry(c.id.clone()).or_insert(c.best);
                *r = (*r + 1) % c.takes.len();
                *r
            }
            (None, TakeMode::Random) => {
                let n = c.takes.len();
                let last = self.rotate.get(&c.id).copied();
                let mut t = random_below(n);
                if n > 1 && Some(t) == last {
                    t = (t + 1 + random_below(n - 1)) % n;
                }
                self.rotate.insert(c.id.clone(), t);
                t
            }
        };
        Ok(c.takes[t].clone())
    }

    fn voice_for(&mut self, i: usize, take: Option<usize>, cfg: &LibSettings) -> Result<Voice> {
        let tk = self.pick_take(i, take, cfg)?;
        let data = self.cache.take(&self.root, &tk, self.rate)?;
        let id = self.next_voice;
        self.next_voice += 1;
        let c = &self.clips[i];
        let mut v = Voice::new(id, data);
        v.gain = db_to_gain(c.gain_db);
        v.through_fx = c.through_fx;
        Ok(v)
    }

    fn start(&mut self, voices: Vec<(usize, Voice)>, preview: bool) -> Result<Vec<u64>> {
        let player = if preview { self.preview.as_mut() } else { self.player.as_mut() };
        let player = player.ok_or_else(|| anyhow!(tr!("library.audio_isnt_running")))?;
        let mut ids = Vec::new();
        for (i, mut v) in voices {
            if preview {
                v.through_fx = false;
            }
            ids.push(v.id);
            self.playing.insert(v.id, self.clips[i].id.clone());
            self.voice_meta.insert(v.id, (v.data.len(), preview));
            player.play(v)?;
            if !preview {
                self.clips[i].plays += 1;
                self.clips[i].last_played = now();
            }
        }
        self.playing_changed = true;
        Ok(ids)
    }

    fn play(&mut self, i: usize, take: Option<usize>, preview: bool, cfg: &LibSettings) -> Result<u64> {
        let v = self.voice_for(i, take, cfg)?;
        Ok(self.start(vec![(i, v)], preview)?[0])
    }

    /// Queues clips back to back with a gap and crossfade.
    fn play_sequence(&mut self, idx: &[usize], preview: bool, cfg: &LibSettings) -> Result<Vec<u64>> {
        let gap = (cfg.gap_ms.max(0.0) * self.rate as f32 / 1000.0) as usize;
        let xf = (cfg.crossfade_ms.max(0.0) * self.rate as f32 / 1000.0) as usize;
        let mut t = 0usize;
        let mut voices = Vec::new();
        for &i in idx {
            let mut v = self.voice_for(i, None, cfg)?;
            let len = v.data.len();
            let f = xf.min(len / 3);
            v.delay = t;
            v.fade_in = f;
            v.fade_out = f;
            t = (t + len + gap).saturating_sub(f);
            voices.push((i, v));
        }
        self.start(voices, preview)
    }

    /// Renders a sentence offline into one buffer (for "save as clip").
    fn render_sequence(&mut self, idx: &[usize], cfg: &LibSettings) -> Result<Vec<f32>> {
        let gap = (cfg.gap_ms.max(0.0) * self.rate as f32 / 1000.0) as usize;
        let xf = (cfg.crossfade_ms.max(0.0) * self.rate as f32 / 1000.0) as usize;
        let mut out: Vec<f32> = Vec::new();
        let mut t = 0usize;
        for &i in idx {
            let tk = self.pick_take(i, None, cfg)?;
            let data = self.cache.take(&self.root, &tk, self.rate)?;
            let g = db_to_gain(self.clips[i].gain_db);
            let f = xf.min(data.len() / 3);
            if out.len() < t + data.len() {
                out.resize(t + data.len(), 0.0);
            }
            for (k, s) in data.iter().enumerate() {
                let mut e = g;
                if f > 0 && k < f {
                    e *= k as f32 / f as f32;
                }
                if f > 0 && data.len() - k < f {
                    e *= (data.len() - k) as f32 / f as f32;
                }
                out[t + k] += s * e;
            }
            t = (t + data.len() + gap).saturating_sub(f);
        }
        Ok(out)
    }

    fn sentence(&self, text: &str) -> Value {
        let pieces = search::match_sentence(text, 8, |p| self.lookup(p));
        let missing: Vec<&str> = pieces.iter().filter(|p| p.clip.is_none()).map(|p| p.text.as_str()).collect();
        json!({
            "pieces": pieces.iter().map(|p| json!({ "text": p.text, "clip": p.clip.map(|i| self.view(i)) })).collect::<Vec<_>>(),
            "missing": missing,
        })
    }

    /// Stops every voice playing clip `id` (before deleting it, say).
    fn stop_clip(&mut self, id: &str) {
        let voices: Vec<u64> = self.playing.iter().filter(|(_, c)| c.as_str() == id).map(|(v, _)| *v).collect();
        for v in voices {
            for p in [&mut self.player, &mut self.preview].into_iter().flatten() {
                p.stop(v);
            }
        }
    }

    /// What's playing right now, for the now-playing bar.
    fn now_playing(&self) -> Value {
        let mut out = Vec::new();
        for p in [&self.player, &self.preview].into_iter().flatten() {
            for (voice, pos) in p.positions() {
                let (Some(clip), Some(&(len, preview))) = (self.playing.get(&voice), self.voice_meta.get(&voice)) else { continue };
                let title = self.find(clip).map(|i| self.clips[i].title.clone()).unwrap_or_default();
                out.push(json!({
                    "voice": voice, "clip": clip, "title": title, "preview": preview,
                    "pos": pos as f64 / self.rate as f64, "len": len as f64 / self.rate as f64,
                }));
            }
        }
        json!(out)
    }

    fn stop_all(&mut self) {
        if let Some(p) = &mut self.player {
            p.stop_all();
        }
        if let Some(p) = &mut self.preview {
            p.stop_all();
        }
    }

    // -------------------------------------------------------- editing

    fn update(&mut self, args: &Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let i = self.find(&arg::<String>(args, "id")?)?;
        let mut pads_changed = false;
        {
            let c = &mut self.clips[i];
            if let Some(t) = opt::<String>(args, "title") {
                let t = t.trim().to_string();
                if !t.is_empty() && t != c.title {
                    c.title = t;
                    c.needs_title = false;
                    pads_changed |= c.pad.is_some();
                }
            }
            if let Some(v) = opt(args, "tags") {
                let tags: Vec<String> = v;
                c.tags = tags.into_iter().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect();
                c.tags.dedup();
            }
            if args.get("delivery").is_some() {
                c.delivery = opt::<String>(args, "delivery").filter(|d| !d.is_empty());
            }
            if args.get("trigger").is_some() {
                c.trigger = opt::<String>(args, "trigger").map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            }
            if let Some(k) = opt(args, "kind") {
                c.kind = k;
            }
            if let Some(a) = opt::<bool>(args, "action") {
                pads_changed |= a != c.action;
                c.action = a;
            }
            if let Some(g) = opt::<f32>(args, "gain_db") {
                c.gain_db = g.clamp(-30.0, 12.0);
            }
            if let Some(b) = opt(args, "through_fx") {
                c.through_fx = b;
            }
            if let Some(b) = opt(args, "favorite") {
                c.favorite = b;
            }
            if let Some(b) = opt::<usize>(args, "best") {
                c.best = b.min(c.takes.len().saturating_sub(1));
            }
        }
        // Renaming to a title that already exists merges the takes.
        let merged = self.merge_same_title(i);
        if pads_changed {
            ctx.request(HostRequest::RefreshActions);
        }
        self.changed(ctx)?;
        Ok(self.view(merged))
    }

    /// Sets (or with `reset`, restores auto-trim's choice for) the part of a
    /// take that plays. Nothing is cut from the file.
    fn set_trim(&mut self, args: &Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let i = self.find(&arg::<String>(args, "id")?)?;
        let t: usize = arg(args, "take")?;
        let tk = self.clips[i].takes.get(t).cloned().ok_or_else(|| anyhow!(tr!("library.no_such_take")))?;
        let len = tk.file_ms();
        let trim = if opt::<bool>(args, "reset") == Some(true) {
            tk.auto_trim
        } else {
            let a = arg::<u32>(args, "start_ms")?.min(len);
            let b = arg::<u32>(args, "end_ms")?.min(len);
            if b < a + 50 {
                bail!(tr!("library.too_short_to_save"));
            }
            (a > 0 || b < len).then_some([a, b])
        };
        let full = self.cache.get(&self.root, &tk.file, self.rate)?;
        let at = |ms: u32| ((ms as u64 * self.rate as u64 / 1000) as usize).min(full.len());
        let part = match trim {
            Some([a, b]) => &full[at(a)..at(b)],
            None => &full[..],
        };
        let peaks = audio::peaks(part, 48);
        let take = &mut self.clips[i].takes[t];
        take.file_ms = len;
        take.trim = trim;
        take.ms = trim.map_or(len, |[a, b]| b - a);
        take.peaks = peaks;
        self.changed(ctx)?;
        Ok(self.view(i))
    }

    /// The whole file of a take as `bars` peaks, for the trim editor.
    fn take_wave(&mut self, args: &Value) -> Result<Value> {
        let i = self.find(&arg::<String>(args, "id")?)?;
        let t: usize = arg(args, "take")?;
        let tk = self.clips[i].takes.get(t).cloned().ok_or_else(|| anyhow!(tr!("library.no_such_take")))?;
        let full = self.cache.get(&self.root, &tk.file, self.rate)?;
        let bars = opt::<usize>(args, "bars").unwrap_or(240).clamp(16, 2000);
        Ok(json!({ "peaks": audio::peaks(&full, bars), "file_ms": tk.file_ms(), "trim": tk.trim, "auto_trim": tk.auto_trim }))
    }

    /// If clip `i` now shares its title with another, moves its takes there.
    fn merge_same_title(&mut self, i: usize) -> usize {
        let norm = normalize(&self.clips[i].title);
        if self.clips[i].needs_title {
            return i;
        }
        let Some(j) = self.clips.iter().enumerate().position(|(j, c)| j != i && !c.needs_title && normalize(&c.title) == norm) else {
            return i;
        };
        let moved = std::mem::take(&mut self.clips[i].takes);
        let src = self.clips.remove(i);
        let j = if j > i { j - 1 } else { j };
        let dst = &mut self.clips[j];
        dst.takes.extend(moved);
        dst.plays += src.plays;
        dst.favorite |= src.favorite;
        for t in src.tags {
            if !dst.tags.contains(&t) {
                dst.tags.push(t);
            }
        }
        // The merged clip takes over the old one's collections and pads.
        let (old, new) = (src.id, dst.id.clone());
        for k in &mut self.collections {
            if let Some(p) = k.clips.iter().position(|c| *c == old) {
                if k.clips.contains(&new) {
                    k.clips.remove(p);
                } else {
                    k.clips[p] = new.clone();
                }
            }
            for v in k.pads.values_mut() {
                if *v == old {
                    *v = new.clone();
                }
            }
        }
        j
    }

    fn delete(&mut self, id: &str, ctx: &mut ModuleCtx) -> Result<()> {
        let i = self.find(id)?;
        self.stop_clip(id);
        let c = self.clips.remove(i);
        for t in &c.takes {
            self.cache.forget(&t.file);
            let _ = std::fs::remove_file(self.root.join(&t.file));
        }
        let had_pad = self.on_any_pad(&c.id);
        for k in &mut self.collections {
            k.clips.retain(|x| *x != c.id);
            k.pads.retain(|_, x| *x != c.id);
        }
        if had_pad {
            ctx.request(HostRequest::RefreshActions);
        }
        self.changed(ctx)
    }

    fn delete_take(&mut self, id: &str, take: usize, ctx: &mut ModuleCtx) -> Result<Value> {
        let i = self.find(id)?;
        if self.clips[i].takes.len() <= 1 {
            self.delete(id, ctx)?;
            return Ok(Value::Null);
        }
        self.stop_clip(id);
        let k = take.min(self.clips[i].takes.len() - 1);
        let t = self.clips[i].takes.remove(k);
        self.cache.forget(&t.file);
        let _ = std::fs::remove_file(self.root.join(&t.file));
        let c = &mut self.clips[i];
        c.best = c.best.min(c.takes.len() - 1);
        self.changed(ctx)?;
        Ok(self.view(i))
    }

    // -------------------------------------------------------- collections

    fn on_any_pad(&self, clip: &str) -> bool {
        self.collections.iter().any(|k| k.pads.values().any(|c| c == clip))
    }

    /// The clip's pad in the collection a "col:<id>" filter names.
    fn pad_of(&self, filter: &str, clip: &str) -> Option<u32> {
        let id = filter.strip_prefix("col:")?;
        let k = self.collections.iter().find(|k| k.id == id)?;
        k.pads.iter().find(|(_, c)| c.as_str() == clip).map(|(p, _)| *p)
    }

    fn col(&mut self, id: &str) -> Result<&mut Collection> {
        self.collections.iter_mut().find(|k| k.id == id).ok_or_else(|| anyhow!(tr!("library.no_collection_id", id = id)))
    }

    fn collection_view(&self, k: &Collection) -> Value {
        json!({ "id": k.id, "name": k.name, "count": k.clips.len(), "pads": k.pads.len(), "page_names": k.page_names })
    }

    /// Moves pads from before collections existed into a "Soundboard" collection.
    fn migrate_pads(&mut self) {
        let mut pads = BTreeMap::new();
        for c in &mut self.clips {
            if let Some(p) = c.pad.take() {
                pads.insert(p, c.id.clone());
            }
        }
        if !pads.is_empty() && self.collections.is_empty() {
            self.collections.push(Collection { id: "soundboard".into(), name: "Soundboard".into(), clips: pads.values().cloned().collect(), pads, ..Default::default() });
            let _ = self.save();
        }
    }

    fn collection_cmd(&mut self, cmd: &str, args: &Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let mut actions = false;
        let out = match cmd {
            "collections" => return Ok(json!(self.collections.iter().map(|k| self.collection_view(k)).collect::<Vec<_>>())),
            "collection_create" => {
                let name: String = arg(args, "name")?;
                let name = name.trim().to_string();
                if name.is_empty() {
                    bail!(tr!("library.give_collection_name"));
                }
                let base = search::normalize(&name).replace(' ', "-");
                let base = if base.is_empty() { "collection".to_string() } else { base };
                let mut id = base.clone();
                let mut n = 2;
                while self.collections.iter().any(|k| k.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                self.collections.push(Collection { id: id.clone(), name, ..Default::default() });
                let k = self.collections.last().unwrap();
                self.collection_view(k)
            }
            "collection_rename" => {
                let name: String = arg(args, "name")?;
                let k = self.col(&arg::<String>(args, "id")?)?;
                if !name.trim().is_empty() {
                    k.name = name.trim().to_string();
                }
                Value::Null
            }
            "collection_delete" => {
                let id: String = arg(args, "id")?;
                let had_pads = self.collections.iter().any(|k| k.id == id && !k.pads.is_empty());
                self.collections.retain(|k| k.id != id);
                actions = had_pads;
                Value::Null
            }
            "collection_add" => {
                let clips: Vec<String> = arg(args, "clips")?;
                for c in &clips {
                    self.find(c)?;
                }
                let k = self.col(&arg::<String>(args, "id")?)?;
                for c in clips {
                    if !k.clips.contains(&c) {
                        k.clips.push(c);
                    }
                }
                Value::Null
            }
            "collection_remove" => {
                let clip: String = arg(args, "clip")?;
                let k = self.col(&arg::<String>(args, "id")?)?;
                k.clips.retain(|c| *c != clip);
                k.colors.remove(&clip);
                let before = k.pads.len();
                k.pads.retain(|_, c| *c != clip);
                actions = k.pads.len() != before;
                Value::Null
            }
            "set_pad" => {
                // Puts a clip on a pad (adding it to the collection), or empties the pad.
                let pad: u32 = arg(args, "pad")?;
                let clip: Option<String> = opt(args, "clip");
                if let Some(c) = &clip {
                    self.find(c)?;
                }
                let k = self.col(&arg::<String>(args, "id")?)?;
                match clip {
                    Some(c) => {
                        k.pads.retain(|_, x| *x != c);
                        k.pads.insert(pad.max(1), c.clone());
                        if !k.clips.contains(&c) {
                            k.clips.push(c);
                        }
                    }
                    None => {
                        k.pads.remove(&pad);
                    }
                }
                actions = true;
                Value::Null
            }
            "set_pad_color" => {
                let clip: String = arg(args, "clip")?;
                let color = opt::<String>(args, "color").filter(|c| !c.is_empty());
                if let Some(c) = &color {
                    if !PAD_COLORS.contains(&c.as_str()) {
                        bail!(tr!("library.bad_argument_key_error", key = "color", error = c));
                    }
                }
                let k = self.col(&arg::<String>(args, "id")?)?;
                match color {
                    Some(c) => k.colors.insert(clip, c),
                    None => k.colors.remove(&clip),
                };
                Value::Null
            }
            "set_page_name" => {
                let page: u32 = arg(args, "page")?;
                let name = opt::<String>(args, "name").map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                let k = self.col(&arg::<String>(args, "id")?)?;
                match name {
                    Some(n) => k.page_names.insert(page, n),
                    None => k.page_names.remove(&page),
                };
                Value::Null
            }
            "pads" => {
                let id: String = arg(args, "id")?;
                let k = self.collections.iter().find(|k| k.id == id).ok_or_else(|| anyhow!(tr!("library.no_collection_id", id = id)))?;
                let items: Vec<Value> = k.pads.iter().filter_map(|(p, c)| {
                    let i = self.find(c).ok()?;
                    let mut v = self.view(i);
                    v["pad"] = json!(p);
                    v["color"] = json!(k.colors.get(c));
                    Some(v)
                }).collect();
                return Ok(json!(items));
            }
            _ => bail!(tr!("library.library_unknown_command_cmd", cmd = cmd)),
        };
        if actions {
            ctx.request(HostRequest::RefreshActions);
        }
        self.changed(ctx)?;
        Ok(out)
    }
}

/// A small random number in 0..n (xorshift seeded from the clock).
fn random_below(n: usize) -> usize {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9E37_79B9_7F4A_7C15) | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    if n == 0 {
        0
    } else {
        (x % n as u64) as usize
    }
}

impl Module for Library {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        "Library"
    }

    fn actions(&self, _settings: &Value) -> Vec<ActionInfo> {
        let mut v = vec![
            ActionInfo::new(ID, "library.search", &tr!("library.quick_search_play_clip"), false),
            ActionInfo::new(ID, "library.record", &tr!("library.record_clip_while_held"), true),
            ActionInfo::new(ID, "library.record_toggle", &tr!("library.record_clip_start_stop"), false),
            ActionInfo::new(ID, "library.clip_that", &tr!("library.clip_that_save_last_few"), false),
            ActionInfo::new(ID, "library.stop", &tr!("library.stop_all_clips"), false),
            ActionInfo::new(ID, "library.trigger_hold", &tr!("library.trigger_hold_action"), true),
        ];
        // Every clip on a pad, in any collection, gets a hotkey action, and
        // so does any clip given a hotkey of its own.
        let mut seen = std::collections::HashSet::new();
        let own: Vec<String> = self.clips.iter().filter(|c| c.action).map(|c| c.id.clone()).collect();
        for k in self.collections.iter().map(|k| k.pads.values().cloned().collect::<Vec<_>>()).chain(std::iter::once(own)) {
            for c in &k {
                if seen.insert(c.clone()) {
                    if let Ok(i) = self.find(c) {
                        v.push(ActionInfo::new(ID, &format!("library.play.{c}"), &tr!("library.play_action", title = self.clips[i].title), false));
                    }
                }
            }
        }
        v
    }

    fn buses(&mut self) -> Vec<(BusInfo, Box<dyn Node>)> {
        let (player, pnode) = Player::new();
        let (preview, vnode) = Player::new();
        let (tap, tnode, ctl) = Tap::new(30.0, self.rate);
        self.player = Some(player);
        self.preview = Some(preview);
        self.tap = Some(tap);
        self.tap_ctl = Some(ctl);
        self.trigger_hold = None;
        self.playing.clear();
        self.rec = None;
        vec![
            (
                BusInfo { id: "library".into(), name: tr!("library.bus_library"), default: BusState { gain_db: 0.0, mute: false, to_mic: true, to_ear: true, to_voc: false } },
                Box::new(Both(pnode, tnode)),
            ),
            (
                BusInfo { id: PREVIEW_BUS.into(), name: String::new(), default: BusState { gain_db: 0.0, mute: false, to_mic: false, to_ear: true, to_voc: false } },
                Box::new(vnode),
            ),
        ]
    }

    fn on_engine_started(&mut self, sample_rate: u32) {
        if sample_rate != self.rate {
            self.cache.clear();
        }
        self.rate = sample_rate;
        if let Some(t) = &mut self.tap {
            t.set_rate(30.0, sample_rate);
        }
    }

    fn on_action(&mut self, action: &str, pressed: bool, ctx: &mut ModuleCtx) {
        let cfg = Self::cfg(ctx);
        let result: Result<()> = (|| {
            match (action, pressed) {
                ("library.search", true) => ctx.emit_global("overlay:open", json!({ "mode": "search" })),
                ("library.trigger_hold", true) => self.trigger_hold_start(),
                ("library.trigger_hold", false) => self.trigger_hold_end(ctx),
                ("library.record", true) => self.record_start(None, true, ctx)?,
                ("library.record", false) => {
                    if self.rec.is_some() {
                        self.record_stop(ctx)?;
                    }
                }
                ("library.record_toggle", true) => {
                    if self.rec.is_some() {
                        self.record_stop(ctx)?;
                    } else {
                        self.record_start(None, true, ctx)?;
                        ctx.toast(tr!("library.recording_press_again_to_stop"));
                    }
                }
                ("library.clip_that", true) => {
                    self.clip_that(ctx)?;
                }
                ("library.stop", true) => self.stop_all(),
                (a, true) if a.starts_with("library.play.") => {
                    let i = self.find(&a["library.play.".len()..])?;
                    self.play(i, None, false, &cfg)?;
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            ctx.toast(e.to_string());
        }
    }

    fn call(&mut self, cmd: &str, args: Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let cfg = Self::cfg(ctx);
        Ok(match cmd {
            "list" => self.list(&args),
            "facets" => self.facets(),
            "collections" | "collection_create" | "collection_rename" | "collection_delete" | "collection_add" | "collection_remove" | "set_pad" | "set_pad_color" | "set_page_name" | "pads" => self.collection_cmd(cmd, &args, ctx)?,
            "get" => {
                let i = self.find(&arg::<String>(&args, "id")?)?;
                let mut v = self.view(i);
                v["take_list"] = json!(self.clips[i].takes);
                v
            }
            "settings" => json!(cfg),
            "set_settings" => {
                let mut cur = serde_json::to_value(&cfg)?;
                if let (Some(c), Some(patch)) = (cur.as_object_mut(), args.as_object()) {
                    for (k, v) in patch {
                        c.insert(k.clone(), v.clone());
                    }
                }
                let parsed: LibSettings = serde_json::from_value(cur)?;
                *ctx.settings = serde_json::to_value(&parsed)?;
                json!(parsed)
            }
            "record_start" => {
                self.record_start(opt(&args, "title"), false, ctx)?;
                Value::Null
            }
            "record_stop" => {
                let i = self.record_stop(ctx)?;
                self.view(i)
            }
            "record_cancel" => {
                self.record_cancel(ctx);
                Value::Null
            }
            "update" => self.update(&args, ctx)?,
            "set_trim" => self.set_trim(&args, ctx)?,
            "take_wave" => self.take_wave(&args)?,
            "delete" => {
                self.delete(&arg::<String>(&args, "id")?, ctx)?;
                Value::Null
            }
            "delete_take" => self.delete_take(&arg::<String>(&args, "id")?, arg(&args, "take")?, ctx)?,
            "play" | "preview" => {
                let i = self.find(&arg::<String>(&args, "id")?)?;
                let id = self.play(i, opt(&args, "take"), cmd == "preview", &cfg)?;
                json!(id)
            }
            "seek" => {
                let voice: u64 = arg(&args, "voice")?;
                let secs: f64 = arg(&args, "secs")?;
                for p in [&mut self.player, &mut self.preview].into_iter().flatten() {
                    p.seek(voice, secs * self.rate as f64);
                }
                Value::Null
            }
            "now_playing" => self.now_playing(),
            "stop" => {
                match opt::<u64>(&args, "voice") {
                    Some(v) => {
                        if let Some(p) = &mut self.player {
                            p.stop(v);
                        }
                        if let Some(p) = &mut self.preview {
                            p.stop(v);
                        }
                    }
                    None => self.stop_all(),
                }
                Value::Null
            }
            "sentence" => self.sentence(&arg::<String>(&args, "text")?),
            "play_sequence" => {
                let ids: Vec<String> = arg(&args, "ids")?;
                let idx = ids.iter().map(|id| self.find(id)).collect::<Result<Vec<_>>>()?;
                let mut cfg = cfg;
                if let Some(g) = opt(&args, "gap_ms") {
                    cfg.gap_ms = g;
                }
                if let Some(x) = opt(&args, "crossfade_ms") {
                    cfg.crossfade_ms = x;
                }
                json!(self.play_sequence(&idx, opt(&args, "preview").unwrap_or(false), &cfg)?)
            }
            "save_sequence" => {
                let ids: Vec<String> = arg(&args, "ids")?;
                let title: String = arg(&args, "title")?;
                let idx = ids.iter().map(|id| self.find(id)).collect::<Result<Vec<_>>>()?;
                let x = self.render_sequence(&idx, &cfg)?;
                let i = self.add_take(Some(&title), &x, self.rate, Some(Kind::Phrase), &cfg)?;
                self.changed(ctx)?;
                self.view(i)
            }
            "clip_that" => {
                let i = self.clip_that(ctx)?;
                self.view(i)
            }
            "import" => {
                // The file picker runs on its own thread so audio and meters keep going.
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let files = rfd::FileDialog::new().set_title(tr!("library.import_dialog_title")).add_filter(tr!("library.audio_files"), &["wav", "mp3", "ogg", "flac"]).pick_files();
                    let _ = tx.send(files.unwrap_or_default());
                });
                self.imports = Some((rx, opt(&args, "collection")));
                Value::Null
            }
            "import_paths" => {
                let paths: Vec<PathBuf> = arg(&args, "paths")?;
                let into: Option<String> = opt(&args, "collection");
                json!(self.import(paths, opt(&args, "kind"), into.as_deref(), ctx)?)
            }
            "speech_status" => self.speech_status(&cfg),
            "set_speech" => {
                let mut c = cfg.clone();
                if let Some(b) = opt(&args, "transcribe") {
                    c.transcribe = b;
                }
                if let Some(m) = opt::<String>(&args, "model") {
                    if speech::MODELS.iter().any(|x| x.name == m) {
                        c.whisper_model = m;
                    }
                }
                *ctx.settings = serde_json::to_value(&c)?;
                self.speech_error_shown = false;
                self.speech_status(&c)
            }
            "download_model" => {
                let name: String = arg(&args, "name")?;
                if !speech::MODELS.iter().any(|m| m.name == name) {
                    bail!(tr!("library.unknown_model_name", name = name));
                }
                if self.download.is_some() {
                    bail!(tr!("library.download_is_already_running"));
                }
                self.download = Some(speech::download(self.models_dir.clone(), name.clone()));
                self.last_progress = Some(speech::Progress { name, done: 0, total: 0, finished: false, error: None });
                Value::Null
            }
            "delete_model" => {
                let name: String = arg(&args, "name")?;
                if speech::MODELS.iter().any(|m| m.name == name) {
                    std::fs::remove_file(speech::model_path(&self.models_dir, &name)).ok();
                }
                self.speech = None; // drops the loaded model
                self.speech_status(&cfg)
            }
            "transcribe_untitled" => {
                if self.model_file(&cfg).is_none() {
                    bail!(tr!("library.download_speech_model_first"));
                }
                let todo: Vec<usize> = (0..self.clips.len()).filter(|&i| self.clips[i].needs_title && !self.awaiting.contains_key(&self.clips[i].id)).collect();
                let mut n = 0;
                for i in todo {
                    let Some(t) = self.clips[i].best_take().cloned() else { continue };
                    if let Ok(x) = self.cache.take(&self.root, &t, self.rate) {
                        if self.queue_transcription(i, x.to_vec(), self.rate, false, &LibSettings { transcribe: true, ..cfg.clone() }) {
                            n += 1;
                        }
                    }
                }
                json!(n)
            }
            "status" => json!({
                "recording": self.rec.is_some(),
                "secs": self.tap.as_ref().map_or(0.0, |t| t.take_len() as f32 / self.rate as f32),
                "playing": self.playing.values().collect::<Vec<_>>(),
            }),
            other => bail!(tr!("library.library_unknown_command_other", other = other)),
        })
    }

    fn tick(&mut self, ctx: &mut ModuleCtx) {
        if let Some(t) = &mut self.tap {
            t.drain();
        }
        if self.rec.is_some() {
            self.rec_tick += 1;
            if self.rec_tick % 2 == 0 {
                let (secs, level) = self.tap.as_ref().map_or((0.0, 0.0), |t| (t.take_len() as f32 / self.rate as f32, t.level(self.rate as usize / 20)));
                ctx.emit("rec_level", json!({ "secs": secs, "level": level }));
                if secs >= 115.0 {
                    if let Err(e) = self.record_stop(ctx) {
                        ctx.toast(e.to_string());
                    }
                }
            }
        }
        for p in [&mut self.player, &mut self.preview].into_iter().flatten() {
            for id in p.finished() {
                self.playing.remove(&id);
                self.voice_meta.remove(&id);
                self.playing_changed = true;
            }
        }
        // Positions for the now-playing bar, about 7 times a second.
        self.now_tick = self.now_tick.wrapping_add(1);
        if !self.playing.is_empty() && self.now_tick % 3 == 0 {
            ctx.emit("now_playing", self.now_playing());
        }
        if self.playing_changed {
            self.playing_changed = false;
            let ids: Vec<&String> = self.playing.values().collect();
            ctx.emit("playing", json!(ids));
            // Play counts changed; save at most when playback settles.
            if ids.is_empty() {
                let _ = self.save();
            }
        }
        self.listen_for_triggers(ctx);
        if let Some(sp) = &mut self.speech {
            for d in sp.poll() {
                if d.key.starts_with("trigger:") {
                    self.trigger_busy = false;
                    if let Ok(text) = d.text {
                        self.fire_triggers(&text, ctx);
                    }
                } else {
                    self.apply_transcript(&d.key, d.text, ctx);
                }
            }
        }
        if let Some(rx) = &self.download {
            let mut last = None;
            while let Ok(p) = rx.try_recv() {
                last = Some(p);
            }
            if let Some(p) = last {
                ctx.emit("model_progress", json!(p));
                if p.finished {
                    self.download = None;
                    match &p.error {
                        Some(e) => ctx.toast(tr!("library.model_download_failed_error", error = e)),
                        None => {
                            // Switch to it unless the chosen model is already installed.
                            let mut c: LibSettings = serde_json::from_value(ctx.settings.clone()).unwrap_or_default();
                            if !speech::model_path(&self.models_dir, &c.whisper_model).exists() || c.whisper_model == p.name {
                                c.whisper_model = p.name.clone();
                                if let Ok(v) = serde_json::to_value(&c) {
                                    *ctx.settings = v;
                                }
                                ctx.toast(tr!("library.speech_model_name_installed_and", name = p.name));
                            } else {
                                ctx.toast(tr!("library.speech_model_name_installed_pick", name = p.name));
                            }
                        }
                    }
                }
                self.last_progress = Some(p);
            }
        }
        if let Some((rx, _)) = &self.imports {
            if let Ok(paths) = rx.try_recv() {
                let into = self.imports.take().and_then(|(_, into)| into);
                if !paths.is_empty() {
                    if let Err(e) = self.import(paths, None, into.as_deref(), ctx) {
                        ctx.toast(tr!("library.import_failed_error", error = e));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn random_takes_cover_every_take() {
        let mut seen = [0; 4];
        for _ in 0..400 {
            seen[super::random_below(4)] += 1;
        }
        assert!(seen.iter().all(|n| *n > 40), "{seen:?}");
        assert_eq!(super::random_below(1), 0);
    }

    use super::*;
    use ditto_host::DataDir;

    struct Env {
        _dir: tempfile::TempDir,
        data: DataDir,
        settings: Value,
        events: Vec<(String, Value)>,
        reqs: Vec<HostRequest>,
    }

    impl Env {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data = DataDir::at(dir.path().to_path_buf()).unwrap();
            Self { _dir: dir, data, settings: json!({}), events: Vec::new(), reqs: Vec::new() }
        }
        fn call(&mut self, lib: &mut Library, cmd: &str, args: Value) -> Result<Value> {
            let mut ctx = ModuleCtx::new(ID, &self.data, 48_000, &mut self.settings, &mut self.events, &mut self.reqs);
            lib.call(cmd, args, &mut ctx)
        }
    }

    fn speech(secs: f32) -> Vec<f32> {
        let rate = 48_000.0;
        let mut x = vec![0.0f32; 4800];
        x.extend((0..(secs * rate) as usize).map(|i| 0.2 * (i as f32 * 220.0 * std::f32::consts::TAU / rate).sin()));
        x.extend(vec![0.0f32; 4800]);
        x
    }

    fn add(lib: &mut Library, title: &str) -> String {
        let i = lib.add_take(Some(title), &speech(0.3), 48_000, None, &LibSettings::default()).unwrap();
        lib.reindex();
        lib.clips[i].id.clone()
    }

    #[test]
    fn takes_merge_by_title_and_persist() {
        let mut env = Env::new();
        let root = env.data.path("library");
        let mut lib = Library::open(root.clone());
        let a = add(&mut lib, "Hello");
        let b = add(&mut lib, "hello!");
        assert_eq!(a, b);
        add(&mut lib, "No way");
        lib.save().unwrap();
        let lib2 = Library::open(root);
        assert_eq!(lib2.clips.len(), 2);
        assert_eq!(lib2.clips[0].takes.len(), 2);
        assert_eq!(lib2.clips[1].kind, Kind::Phrase);
        assert!(lib2.root.join(&lib2.clips[0].takes[1].file).exists());
        let f = env.call(&mut Library::open(env.data.path("library")), "facets", Value::Null).unwrap();
        assert_eq!(f["filters"]["phrase"], 1);
        assert_eq!(f["takes"], 3);
    }

    #[test]
    fn trim_is_non_destructive_and_resets_to_auto() {
        let mut env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        // 0.1 s quiet, 0.3 s tone, 0.1 s quiet, saved with an auto-trim of the tone.
        let x = speech(0.3);
        let i = lib.add_take_trimmed(Some("Beep"), &x, 48_000, None, &LibSettings::default(), Some(4800..19_200)).unwrap();
        let id = lib.clips[i].id.clone();
        let tk = lib.clips[i].takes[0].clone();
        assert_eq!((tk.trim, tk.auto_trim, tk.ms, tk.file_ms()), (Some([100, 400]), Some([100, 400]), 300, 500));
        let cfg = LibSettings::default();
        assert_eq!(lib.voice_for(i, None, &cfg).unwrap().data.len(), 14_400, "plays only the trimmed part");

        // Widen past auto-trim: the file still has it.
        env.call(&mut lib, "set_trim", json!({ "id": id, "take": 0, "start_ms": 0, "end_ms": 450 })).unwrap();
        assert_eq!(lib.clips[i].takes[0].ms, 450);
        assert_eq!(lib.voice_for(i, None, &cfg).unwrap().data.len(), 21_600);
        let w = env.call(&mut lib, "take_wave", json!({ "id": id, "take": 0, "bars": 100 })).unwrap();
        assert_eq!(w["peaks"].as_array().unwrap().len(), 100);
        assert_eq!(w["file_ms"], 500);

        // The whole file means no trim; reset goes back to auto-trim's choice.
        env.call(&mut lib, "set_trim", json!({ "id": id, "take": 0, "start_ms": 0, "end_ms": 500 })).unwrap();
        assert_eq!(lib.clips[i].takes[0].trim, None);
        assert!(env.call(&mut lib, "set_trim", json!({ "id": id, "take": 0, "start_ms": 200, "end_ms": 220 })).is_err(), "too short");
        env.call(&mut lib, "set_trim", json!({ "id": id, "take": 0, "reset": true })).unwrap();
        assert_eq!(lib.clips[i].takes[0].trim, Some([100, 400]));
        assert_eq!(audio::read_audio(&lib.root.join(&tk.file)).unwrap().0.len(), x.len(), "the file is never cut");
        lib.save().unwrap();
        assert_eq!(Library::open(env.data.path("library")).clips[0].takes[0].trim, Some([100, 400]));
    }

    #[test]
    fn search_and_sentence() {
        let mut env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        for t in ["I", "am", "not", "going to", "do", "that", "Nice shot", "No"] {
            add(&mut lib, t);
        }
        let r = env.call(&mut lib, "list", json!({ "query": "nise sh" })).unwrap();
        assert_eq!(r["items"][0]["title"], "Nice shot");
        let r = env.call(&mut lib, "list", json!({ "query": "no" })).unwrap();
        assert_eq!(r["items"][0]["title"], "No");
        let s = env.call(&mut lib, "sentence", json!({ "text": "I am not going to do that today" })).unwrap();
        assert_eq!(s["missing"], json!(["today"]));
        assert_eq!(s["pieces"][3]["text"], "going to");
    }

    #[test]
    fn rename_into_existing_title_merges() {
        let mut env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        let hello = add(&mut lib, "Hello");
        let i = lib.add_take(None, &speech(0.3), 48_000, None, &LibSettings::default()).unwrap();
        let untitled = lib.clips[i].id.clone();
        assert!(lib.clips[i].needs_title);
        assert_eq!(lib.clips[i].title, "Untitled 1");
        let v = env.call(&mut lib, "update", json!({ "id": untitled, "title": "hello" })).unwrap();
        assert_eq!(v["id"], hello);
        assert_eq!(v["takes"], 2);
        assert_eq!(lib.clips.len(), 1);
    }

    #[test]
    fn sequence_render_includes_gaps() {
        let env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        let a = add(&mut lib, "one");
        let b = add(&mut lib, "two");
        let ia = lib.find(&a).unwrap();
        let ib = lib.find(&b).unwrap();
        let len = lib.clips[ia].takes[0].ms as usize * 48;
        let cfg = LibSettings { gap_ms: 100.0, crossfade_ms: 0.0, ..Default::default() };
        let x = lib.render_sequence(&[ia, ib], &cfg).unwrap();
        let expect = 2 * len + 4800;
        assert!(x.len().abs_diff(expect) < 200, "{} vs {}", x.len(), expect);
    }

    #[test]
    fn trigger_key_keeps_the_voice_off_the_mic_and_hears_the_phrase() {
        let mut env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        assert!(lib.actions(&Value::Null).iter().any(|a| a.id == "library.trigger_hold" && a.hold));
        let mut buses = lib.buses();
        let node = &mut buses[0].1;
        let block = vec![0.0f32; 480];
        for _ in 0..20 {
            node.observe(&block, &block); // enough history for the pre-roll
        }
        assert!(node.voice_to_mic() && node.voice_open(), "open by default");

        let mut ctx = ModuleCtx::new(ID, &env.data, 48_000, &mut env.settings, &mut env.events, &mut env.reqs);
        lib.on_action("library.trigger_hold", true, &mut ctx);
        assert!(!node.voice_to_mic(), "held: the voice stays off the mic");
        assert!(node.voice_open(), "held: you still hear yourself");
        let talk = speech(0.5);
        for c in talk.chunks(480) {
            node.observe(c, c);
        }
        let held = lib.trigger_hold_take().expect("the phrase");
        assert!(node.voice_to_mic(), "released: the mic opens again");
        let pre = (triggers::PREROLL_SECS * 48_000.0) as usize;
        assert_eq!(held.len(), talk.len() + pre);

        // A tap too short to be a phrase is ignored; with no trigger phrases
        // set, letting go says so instead of doing nothing.
        lib.on_action("library.trigger_hold", true, &mut ctx);
        node.observe(&block, &block);
        assert!(lib.trigger_hold_take().is_none());
        lib.on_action("library.trigger_hold", true, &mut ctx);
        for c in talk.chunks(480) {
            node.observe(c, c);
        }
        lib.on_action("library.trigger_hold", false, &mut ctx);
        assert!(node.voice_to_mic());
        assert!(matches!(env.reqs.last(), Some(HostRequest::Toast(t)) if t == &tr!("library.no_trigger_phrases_yet")));
    }

    #[test]
    fn pads_become_actions() {
        let mut env = Env::new();
        let mut lib = Library::open(env.data.path("library"));
        let id = add(&mut lib, "Airhorn");
        let k = env.call(&mut lib, "collection_create", json!({ "name": "Raid night" })).unwrap();
        let kid = k["id"].as_str().unwrap().to_string();
        assert_eq!(kid, "raid-night");
        env.call(&mut lib, "set_pad", json!({ "id": kid, "pad": 1, "clip": id })).unwrap();
        assert!(lib.actions(&Value::Null).iter().any(|a| a.id == format!("library.play.{id}")));
        assert!(matches!(env.reqs.last(), Some(HostRequest::RefreshActions)));
        let pads = env.call(&mut lib, "pads", json!({ "id": kid })).unwrap();
        assert_eq!(pads[0]["pad"], 1);
        assert!(pads[0]["color"].is_null());
        // Colours follow the clip to another pad; pages can be named.
        env.call(&mut lib, "set_pad_color", json!({ "id": kid, "clip": id, "color": "teal" })).unwrap();
        assert!(env.call(&mut lib, "set_pad_color", json!({ "id": kid, "clip": id, "color": "chartreuse" })).is_err());
        env.call(&mut lib, "set_pad", json!({ "id": kid, "pad": 20, "clip": id })).unwrap();
        let pads = env.call(&mut lib, "pads", json!({ "id": kid })).unwrap();
        assert_eq!((pads[0]["pad"].as_u64(), pads[0]["color"].as_str()), (Some(20), Some("teal")));
        env.call(&mut lib, "set_page_name", json!({ "id": kid, "page": 1, "name": " Memes " })).unwrap();
        assert_eq!(env.call(&mut lib, "collections", Value::Null).unwrap()[0]["page_names"]["1"], "Memes");
        lib.save().unwrap();
        let again = Library::open(env.data.path("library"));
        assert_eq!(again.collections[0].colors.get(&id).map(String::as_str), Some("teal"));
        env.call(&mut lib, "set_pad", json!({ "id": kid, "pad": 1, "clip": id })).unwrap();
        let listed = env.call(&mut lib, "list", json!({ "filter": format!("col:{kid}") })).unwrap();
        assert_eq!(listed["total"], 1);
        // Emptying the pad keeps the clip in the collection; deleting the clip removes it.
        env.call(&mut lib, "set_pad", json!({ "id": kid, "pad": 1 })).unwrap();
        assert!(!lib.actions(&Value::Null).iter().any(|a| a.id == format!("library.play.{id}")));
        assert_eq!(env.call(&mut lib, "collections", Value::Null).unwrap()[0]["count"], 1);
        env.call(&mut lib, "delete", json!({ "id": id })).unwrap();
        assert_eq!(env.call(&mut lib, "collections", Value::Null).unwrap()[0]["count"], 0);
    }

    #[test]
    fn old_pads_move_into_a_soundboard_collection() {
        let env = Env::new();
        let root = env.data.path("library");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.json"), r#"{"version":1,"clips":[{"id":"a","title":"Airhorn","pad":3}]}"#).unwrap();
        let lib = Library::open(root);
        assert_eq!(lib.collections.len(), 1);
        assert_eq!(lib.collections[0].pads.get(&3).map(String::as_str), Some("a"));
        assert!(lib.clips[0].pad.is_none());
    }
}
