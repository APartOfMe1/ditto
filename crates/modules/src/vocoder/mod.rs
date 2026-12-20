//! Song Vocoder: your voice sings a song in real time.
//!
//! Modes:
//! - classic: the song (or its quick instrumental) is the vocoder carrier
//! - synth: a saw+sub synth playing the song's melody is the carrier
//! - follow: your live voice is pitch-corrected to the melody (auto-tune)
//!
//! Mixer buses routed to VOC (media, YouTube, library clips…) are vocoded
//! along with your voice in every mode, while a song plays.
//!
//! Melodies come from a MIDI file or are found in the audio by pitch
//! tracking, so instrumentals (e.g. the Tetris theme) work too.
//! Songs live in `<data>/songs/<id>/` with a `song.json`.

pub mod dsp;
pub mod melody;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use ditto_engine::{BusState, Node};
use ditto_host::storage::{load_json, save_json};
use ditto_host::{ActionInfo, BusInfo, Module, ModuleCtx};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audio;
use dsp::{Backing, Bank, BankSettings, Corrector, Synth, MAX_BANDS};
use melody::Note;
use ditto_strings::tr;

pub const ID: &str = "vocoder";

// ------------------------------------------------------------ settings

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Classic,
    Synth,
    Follow,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Carrier {
    /// The full song.
    #[default]
    #[serde(alias = "live")]
    Mix,
    /// The song with centre-panned vocals cancelled (needs a stereo file).
    Inst,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MusicSource {
    /// The song audio plays under your voice.
    #[default]
    Song,
    /// A simple synth plays the MIDI file's tracks.
    Midi,
    None,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VocSettings {
    pub mode: Mode,
    pub carrier: Carrier,
    pub backing: MusicSource,
    pub bands: u32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// Formant shift in bands (-6..6).
    pub formant: f32,
    pub sibilance: f32,
    /// Vocoded voice level (0..1.5).
    pub wet: f32,
    /// Your normal voice mixed in (0..1).
    pub dry: f32,
    /// Backing track level (0..1.5).
    pub music: f32,
    /// Melody follow: how hard to pull to the note (0..1).
    pub strength: f32,
    /// While a song plays, others hear the vocoder instead of your normal voice.
    pub replace_voice: bool,
    /// Ignore quiet room noise so it doesn't make the carrier speak.
    pub gate: bool,
    /// Keep the vocoder about as loud as your normal voice, whatever the settings.
    #[serde(default = "yes")]
    pub auto_level: bool,
    pub speed: f32,
    pub last_song: Option<String>,
}

impl Default for VocSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Classic,
            carrier: Carrier::Mix,
            backing: MusicSource::Song,
            bands: 24,
            attack_ms: 4.0,
            release_ms: 60.0,
            formant: 0.0,
            sibilance: 0.3,
            wet: 1.0,
            dry: 0.0,
            music: 0.6,
            strength: 0.85,
            replace_voice: true,
            gate: true,
            auto_level: true,
            speed: 1.0,
            last_song: None,
        }
    }
}

// ------------------------------------------------------------ shared state

fn f(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}
fn setf(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn yes() -> bool {
    true
}

/// Leaves normal levels alone and rounds off peaks above 0.8 instead of clipping.
#[inline]
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.8 {
        x
    } else {
        x.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh())
    }
}

/// Parameters the audio thread reads every block.
pub struct Params {
    mode: AtomicU8,
    carrier: AtomicU8,
    backing: AtomicU8,
    bands: AtomicU32,
    attack: AtomicU32,
    release: AtomicU32,
    formant: AtomicU32,
    sibilance: AtomicU32,
    wet: AtomicU32,
    dry: AtomicU32,
    music: AtomicU32,
    strength: AtomicU32,
    replace: AtomicBool,
    gate: AtomicBool,
    auto_level: AtomicBool,
    speed: AtomicU32,
    // transport
    playing: AtomicBool,
    seek: AtomicU64,
    loop_a: AtomicU64,
    loop_b: AtomicU64,
    /// Position in song samples (f64 bits).
    pos: AtomicU64,
    // meters
    bands_env: [AtomicU32; MAX_BANDS],
    pitch: AtomicU32,
    target: AtomicU32,
}

const NONE: u64 = u64::MAX;

impl Params {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(0),
            carrier: AtomicU8::new(0),
            backing: AtomicU8::new(0),
            bands: AtomicU32::new(24),
            attack: AtomicU32::new(4f32.to_bits()),
            release: AtomicU32::new(60f32.to_bits()),
            formant: AtomicU32::new(0),
            sibilance: AtomicU32::new(0.3f32.to_bits()),
            wet: AtomicU32::new(1f32.to_bits()),
            dry: AtomicU32::new(0),
            music: AtomicU32::new(0.6f32.to_bits()),
            strength: AtomicU32::new(0.85f32.to_bits()),
            replace: AtomicBool::new(true),
            gate: AtomicBool::new(true),
            auto_level: AtomicBool::new(true),
            speed: AtomicU32::new(1f32.to_bits()),
            playing: AtomicBool::new(false),
            seek: AtomicU64::new(NONE),
            loop_a: AtomicU64::new(NONE),
            loop_b: AtomicU64::new(NONE),
            pos: AtomicU64::new(0f64.to_bits()),
            bands_env: std::array::from_fn(|_| AtomicU32::new(0)),
            pitch: AtomicU32::new(0),
            target: AtomicU32::new(0),
        })
    }

    fn apply(&self, s: &VocSettings) {
        self.mode.store(s.mode as u8, Ordering::Relaxed);
        self.carrier.store(s.carrier as u8, Ordering::Relaxed);
        self.backing.store(s.backing as u8, Ordering::Relaxed);
        self.bands.store(s.bands.clamp(4, MAX_BANDS as u32), Ordering::Relaxed);
        setf(&self.attack, s.attack_ms);
        setf(&self.release, s.release_ms);
        setf(&self.formant, s.formant);
        setf(&self.sibilance, s.sibilance);
        setf(&self.wet, s.wet);
        setf(&self.dry, s.dry);
        setf(&self.music, s.music);
        setf(&self.strength, s.strength);
        self.replace.store(s.replace_voice, Ordering::Relaxed);
        self.gate.store(s.gate, Ordering::Relaxed);
        self.auto_level.store(s.auto_level, Ordering::Relaxed);
        setf(&self.speed, s.speed.clamp(0.5, 2.0));
    }

    fn bank_settings(&self) -> BankSettings {
        BankSettings {
            bands: self.bands.load(Ordering::Relaxed) as usize,
            attack_ms: f(&self.attack),
            release_ms: f(&self.release),
            formant: f(&self.formant),
            sibilance: f(&self.sibilance),
            whiten: self.mode.load(Ordering::Relaxed) == Mode::Classic as u8,
            ..BankSettings::default()
        }
    }

    fn position(&self) -> f64 {
        f64::from_bits(self.pos.load(Ordering::Relaxed))
    }
}

/// A song ready for the audio thread.
pub struct SongData {
    pub mix: Vec<f32>,
    pub inst: Option<Vec<f32>>,
    pub melody: Vec<Note>,
    pub backing: Vec<Note>,
    /// Length in samples at `rate`.
    pub len: usize,
    pub rate: u32,
}

enum Cmd {
    Load(Arc<SongData>),
}

// ------------------------------------------------------------ audio node

/// Plays the backing track on its own bus, so it can be routed apart from
/// the vocoded voice ("others hear the song too").
pub struct MusicNode {
    rx: Consumer<f32>,
}

impl Node for MusicNode {
    // Renders after the vocoder, which fills its ring in the same block.
    fn wants_sidechain(&self) -> bool {
        true
    }
    fn render(&mut self, out: &mut [f32]) -> bool {
        let n = out.len().min(self.rx.slots());
        if n == 0 {
            return false;
        }
        if let Ok(chunk) = self.rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            out[..a.len()].copy_from_slice(a);
            out[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
        }
        true
    }
}

pub struct VocoderNode {
    p: Arc<Params>,
    music_tx: Producer<f32>,
    rx: Consumer<Cmd>,
    trash: Producer<Arc<SongData>>,
    song: Option<Arc<SongData>>,
    sr: f32,
    bank: Bank,
    synth: Synth,
    backing: Backing,
    corrector: Corrector,
    voice: Vec<f32>,
    pos: f64,
    mel_i: usize,
    held: Vec<(u8, u8)>,
    back_held: Vec<(u8, u8)>,
    gate_env: f32,
    /// Auto level: smoothed power of the voice and the vocoder, and the gain between them.
    lvl_voice: f32,
    lvl_voc: f32,
    lvl_gain: f32,
    music_buf: Vec<f32>,
    voc_buf: Vec<f32>,
    /// This block's VOC send: mixer buses vocoded along with your voice.
    send_buf: Vec<f32>,
}

impl VocoderNode {
    fn new(p: Arc<Params>, rx: Consumer<Cmd>, trash: Producer<Arc<SongData>>, music_tx: Producer<f32>) -> Self {
        let sr = 48_000.0;
        Self {
            music_tx,
            bank: Bank::new(sr, p.bank_settings()),
            p,
            rx,
            trash,
            song: None,
            sr,
            synth: Synth::new(sr),
            backing: Backing::new(sr),
            corrector: Corrector::new(sr),
            voice: vec![0.0; ditto_engine::graph::MAX_BLOCK],
            pos: 0.0,
            mel_i: 0,
            held: Vec::with_capacity(16),
            back_held: Vec::with_capacity(32),
            gate_env: 0.0,
            lvl_voice: 0.0,
            lvl_voc: 0.0,
            lvl_gain: 1.0,
            music_buf: vec![0.0; ditto_engine::graph::MAX_BLOCK],
            voc_buf: vec![0.0; ditto_engine::graph::MAX_BLOCK],
            send_buf: vec![0.0; ditto_engine::graph::MAX_BLOCK],
        }
    }

    fn playing(&self) -> bool {
        self.p.playing.load(Ordering::Relaxed) && self.song.is_some()
    }


    /// The noise gate: opens quickly when you talk, closes slowly when you stop.
    #[inline]
    fn gate_in(&mut self, v: f32, gate: bool) -> f32 {
        let lvl = v.abs();
        self.gate_env = if lvl > self.gate_env { lvl } else { self.gate_env * 0.9997 };
        if gate && self.gate_env < 0.003 {
            0.0
        } else {
            v
        }
    }

    /// Auto level: matches the vocoder's loudness to your voice while you
    /// talk, and holds the gain in pauses so silence isn't pumped up.
    #[inline]
    fn level(&mut self, v: f32, voc: f32, a_pow: f32, a_gain: f32) -> f32 {
        self.lvl_voice += (v * v - self.lvl_voice) * a_pow;
        self.lvl_voc += (voc * voc - self.lvl_voc) * a_pow;
        if self.lvl_voice > 1e-5 && self.lvl_voc > 1e-9 {
            let want = (self.lvl_voice / self.lvl_voc).sqrt().clamp(0.25, 16.0);
            self.lvl_gain += (want - self.lvl_gain) * a_gain;
        }
        voc * self.lvl_gain
    }

    fn clear_meters(&self) {
        for a in &self.p.bands_env {
            a.store(0, Ordering::Relaxed);
        }
    }

    fn publish_bands(&self) {
        let env = self.bank.envelopes();
        for (a, e) in self.p.bands_env.iter().zip(env) {
            a.store(e.to_bits(), Ordering::Relaxed);
        }
    }


    /// Updates synth notes for song time `t` (seconds).
    fn update_notes(&mut self, t: f64) {
        let Some(song) = &self.song else { return };
        // Melody: monophonic, sorted; walk an index forward (reset on seeks).
        let m = &song.melody;
        if self.mel_i > m.len() || (self.mel_i > 0 && m[self.mel_i - 1].start > t) {
            self.mel_i = 0;
        }
        while self.mel_i < m.len() && m[self.mel_i].start <= t {
            self.mel_i += 1;
        }
        self.held.clear();
        let mut target = 0.0;
        if self.mel_i > 0 {
            let n = &m[self.mel_i - 1];
            if t < n.end {
                self.held.push((n.key, n.vel));
                target = n.key as f32;
            }
        }
        setf(&self.p.target, target);
        self.synth.set_notes(&self.held);
        if self.p.backing.load(Ordering::Relaxed) == MusicSource::Midi as u8 {
            self.back_held.clear();
            // Backing notes are sorted by start; check the recent window only.
            let b = &song.backing;
            let i = b.partition_point(|n| n.start <= t);
            for n in b[i.saturating_sub(64)..i].iter() {
                if t < n.end && self.back_held.len() < 16 {
                    self.back_held.push((n.key, n.vel));
                }
            }
            self.backing.set_notes(&self.back_held);
        }
    }
}

impl Node for VocoderNode {
    fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate;
        self.bank = Bank::new(sample_rate, self.p.bank_settings());
        self.synth = Synth::new(sample_rate);
        self.backing = Backing::new(sample_rate);
        self.corrector = Corrector::new(sample_rate);
    }

    fn observe(&mut self, raw: &[f32], _voice: &[f32]) {
        while let Ok(Cmd::Load(s)) = self.rx.pop() {
            if let Some(old) = self.song.replace(s) {
                let _ = self.trash.push(old);
            }
            self.pos = 0.0;
            self.mel_i = 0;
        }
        let n = raw.len().min(self.voice.len());
        self.voice[..n].copy_from_slice(&raw[..n]);
    }

    fn voice_open(&self) -> bool {
        !(self.playing() && self.p.replace.load(Ordering::Relaxed))
    }

    /// VOC buses are heard only through the vocoder while a song plays.
    fn takes_send(&self) -> bool {
        self.playing()
    }

    fn wants_sidechain(&self) -> bool {
        true
    }

    fn sidechain(&mut self, send: &[f32]) {
        let n = send.len().min(self.send_buf.len());
        self.send_buf[..n].copy_from_slice(&send[..n]);
    }

    fn render(&mut self, out: &mut [f32]) -> bool {
        if !self.playing() {
            self.clear_meters();
            return false;
        }
        let seek = self.p.seek.swap(NONE, Ordering::Relaxed);
        if seek != NONE {
            self.pos = seek as f64;
            self.mel_i = 0;
        }
        let bs = self.p.bank_settings();
        if bs != self.bank.settings() {
            self.bank.configure(bs);
        }
        let song = self.song.clone().unwrap();
        let ratio = song.rate as f64 / self.sr as f64;
        let speed = f(&self.p.speed) as f64;
        self.update_notes(self.pos / song.rate as f64);

        let mode = self.p.mode.load(Ordering::Relaxed);
        let carrier = self.p.carrier.load(Ordering::Relaxed);
        let backing = self.p.backing.load(Ordering::Relaxed);
        let wet = f(&self.p.wet);
        let dry = f(&self.p.dry);
        let music = f(&self.p.music);
        let strength = f(&self.p.strength);
        let gate = self.p.gate.load(Ordering::Relaxed);
        let auto_level = self.p.auto_level.load(Ordering::Relaxed);
        let a_pow = 1.0 / (0.3 * self.sr);
        let a_gain = 1.0 / (0.6 * self.sr);
        let (la, lb) = (self.p.loop_a.load(Ordering::Relaxed), self.p.loop_b.load(Ordering::Relaxed));
        let target = f(&self.p.target);
        let n = out.len().min(self.voice.len());
        let src = match (carrier, &song.inst) {
            (1, Some(inst)) => &inst[..],
            _ => &song.mix[..],
        };
        let mut ended = false;
        for i in 0..n {
            let v = self.voice[i];
            // What gets vocoded: your voice plus any buses routed to VOC.
            let m = v + self.send_buf[i];
            let k = self.pos as usize;
            let fr = (self.pos - k as f64) as f32;
            let sample = |buf: &[f32]| -> f32 {
                if k + 1 < buf.len() {
                    buf[k] + (buf[k + 1] - buf[k]) * fr
                } else {
                    0.0
                }
            };
            let song_s = sample(&song.mix);
            let vin = self.gate_in(m, gate);
            let voc = match mode {
                0 => self.bank.run(vin, sample(src)),
                1 => {
                    let c = self.synth.sample();
                    self.bank.run(vin, c)
                }
                _ => {
                    let t = if target > 0.0 { Some(target) } else { None };
                    self.corrector.run(vin, t, strength)
                }
            };
            let back = match backing {
                0 => song_s,
                1 => self.backing.sample(),
                _ => 0.0,
            };
            let voc = if auto_level { self.level(m, voc, a_pow, a_gain) } else { voc };
            self.voc_buf[i] = soft_clip(voc * wet + v * dry);
            self.music_buf[i] = back * music;
            self.pos += ratio * speed;
            if lb != NONE && la != NONE && self.pos >= lb as f64 {
                self.pos = la as f64;
                self.mel_i = 0;
            }
            if self.pos as usize >= song.len {
                ended = true;
                break;
            }
            if i % 128 == 127 {
                self.update_notes(self.pos / song.rate as f64);
            }
        }
        out[..n].copy_from_slice(&self.voc_buf[..n]);
        // The music bus reads this in the same block (it comes after us).
        let m = n.min(self.music_tx.slots());
        if let Ok(mut chunk) = self.music_tx.write_chunk(m) {
            let (a, b) = chunk.as_mut_slices();
            let al = a.len();
            a.copy_from_slice(&self.music_buf[..al]);
            b.copy_from_slice(&self.music_buf[al..m]);
            chunk.commit_all();
        }
        if ended {
            self.p.playing.store(false, Ordering::Relaxed);
            self.pos = 0.0;
            self.mel_i = 0;
        }
        self.p.pos.store(self.pos.to_bits(), Ordering::Relaxed);
        self.publish_bands();
        setf(&self.p.pitch, self.corrector.detected_hz);
        true
    }
}

// ------------------------------------------------------------ songs on disk

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Song {
    pub id: String,
    pub title: String,
    /// Audio file name inside the song folder.
    pub audio: Option<String>,
    pub midi: Option<String>,
    pub midi_track: Option<usize>,
    /// "midi", "audio" (pitch-tracked) or empty.
    pub melody_source: String,
    pub melody: Vec<Note>,
    pub secs: f64,
    pub stereo: bool,
    pub created: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn slug(s: &str) -> String {
    let mut out: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches('-').chars().take(40).collect::<String>();
    if out.is_empty() {
        "song".into()
    } else {
        out
    }
}

/// Decodes audio to (mono mix, quick instrumental if stereo, rate).
fn decode(path: &Path) -> Result<(Vec<f32>, Option<Vec<f32>>, u32)> {
    let (l, r, rate) = audio::read_audio_stereo(path)?;
    match r {
        Some(r) => {
            let mix: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
            let inst: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a - b)).collect();
            Ok((mix, Some(inst), rate))
        }
        None => Ok((l, None, rate)),
    }
}

enum Job {
    Loaded(String, Result<Arc<SongData>>),
    Melody(String, Result<Vec<Note>>),
    Progress(String, f32),
}

pub struct Vocoder {
    root: PathBuf,
    songs: Vec<Song>,
    p: Arc<Params>,
    tx: Option<Producer<Cmd>>,
    trash: Option<Consumer<Arc<SongData>>>,
    rate: u32,
    loaded: Option<String>,
    loading: Option<String>,
    jobs_tx: std::sync::mpsc::Sender<Job>,
    jobs: Receiver<Job>,
    imports: Option<Receiver<Vec<PathBuf>>>,
    last_emit: Instant,
    applied: bool,
}

impl Vocoder {
    pub fn open(root: PathBuf) -> Self {
        let mut songs = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let p = e.path().join("song.json");
                if p.exists() {
                    let s: Song = load_json(&p);
                    if !s.id.is_empty() {
                        songs.push(s);
                    }
                }
            }
        }
        songs.sort_by(|a, b| b.created.cmp(&a.created));
        let (jobs_tx, jobs) = channel();
        Self { root, songs, p: Params::new(), tx: None, trash: None, rate: 48_000, loaded: None, loading: None, jobs_tx, jobs, imports: None, last_emit: Instant::now(), applied: false }
    }

    fn cfg(ctx: &ModuleCtx) -> VocSettings {
        serde_json::from_value(ctx.settings.clone()).unwrap_or_default()
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    fn save_song(&self, s: &Song) -> Result<()> {
        save_json(&self.dir(&s.id).join("song.json"), s)
    }

    fn find(&self, id: &str) -> Result<usize> {
        self.songs.iter().position(|s| s.id == id).ok_or_else(|| anyhow!(tr!("vocoder.no_song_id", id = id)))
    }

    fn view(&self, s: &Song) -> Value {
        json!({
            "id": s.id, "title": s.title, "secs": s.secs, "has_audio": s.audio.is_some(), "has_midi": s.midi.is_some(),
            "midi_track": s.midi_track, "melody_source": s.melody_source, "melody_notes": s.melody.len(), "stereo": s.stereo,
            "loaded": self.loaded.as_deref() == Some(&s.id), "loading": self.loading.as_deref() == Some(&s.id),
        })
    }

    fn import(&mut self, paths: Vec<PathBuf>, ctx: &mut ModuleCtx) -> Result<Option<String>> {
        let is_midi = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"));
        let (midis, audios): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| is_midi(p));
        let mut last = None;
        let mut used_midi = vec![false; midis.len()];
        let add = |audio: Option<&PathBuf>, midi: Option<&PathBuf>, this: &mut Self| -> Result<String> {
            let title_src = audio.or(midi).unwrap();
            let title = title_src.file_stem().and_then(|s| s.to_str()).unwrap_or("Song").replace(['_', '-'], " ");
            let mut id = slug(&title);
            while this.songs.iter().any(|s| s.id == id) {
                id = format!("{id}-{}", now() % 1000);
            }
            let dir = this.dir(&id);
            std::fs::create_dir_all(&dir)?;
            let mut song = Song { id: id.clone(), title: title.trim().to_string(), created: now(), ..Default::default() };
            if let Some(a) = audio {
                let name = format!("audio.{}", a.extension().and_then(|e| e.to_str()).unwrap_or("wav").to_lowercase());
                std::fs::copy(a, dir.join(&name))?;
                let (l, r, rate) = audio::read_audio_stereo(&dir.join(&name))?;
                song.secs = l.len() as f64 / rate as f64;
                song.stereo = r.is_some();
                song.audio = Some(name);
            }
            if let Some(m) = midi {
                std::fs::copy(m, dir.join("melody.mid"))?;
                song.midi = Some("melody.mid".into());
                this.apply_midi(&mut song, None)?;
            }
            this.save_song(&song)?;
            this.songs.insert(0, song);
            Ok(id)
        };
        for a in &audios {
            // Pair a MIDI file with the same name, if one was picked too.
            let stem = a.file_stem().map(|s| s.to_ascii_lowercase());
            let m = midis.iter().position(|m| m.file_stem().map(|s| s.to_ascii_lowercase()) == stem);
            if let Some(i) = m {
                used_midi[i] = true;
            }
            last = Some(add(Some(a), m.map(|i| &midis[i]), self)?);
        }
        for (i, m) in midis.iter().enumerate() {
            if !used_midi[i] {
                last = Some(add(None, Some(m), self)?);
            }
        }
        ctx.emit("songs", Value::Null);
        Ok(last)
    }

    /// Reads the song's MIDI file and sets the melody from `track` (or a guess).
    fn apply_midi(&self, song: &mut Song, track: Option<usize>) -> Result<Vec<melody::MidiTrack>> {
        let file = song.midi.as_ref().ok_or_else(|| anyhow!(tr!("vocoder.no_midi_file")))?;
        let tracks = melody::read_midi(&self.dir(&song.id).join(file))?;
        let pick = track.and_then(|t| tracks.iter().position(|x| x.index == t)).or_else(|| melody::guess_melody_track(&tracks));
        if let Some(i) = pick {
            song.melody = melody::monophonic(&tracks[i].notes);
            song.midi_track = Some(tracks[i].index);
            song.melody_source = "midi".into();
        }
        let end = tracks.iter().flat_map(|t| t.notes.iter().map(|n| n.end)).fold(0.0, f64::max);
        if song.audio.is_none() {
            song.secs = end + 1.0;
        }
        Ok(tracks)
    }

    /// Decodes and sends a song to the audio thread (on a worker thread).
    fn load(&mut self, id: &str) -> Result<()> {
        let i = self.find(id)?;
        let song = self.songs[i].clone();
        let dir = self.dir(id);
        let rate = self.rate;
        let tx = self.jobs_tx.clone();
        self.loading = Some(id.to_string());
        std::thread::spawn(move || {
            let r = (|| -> Result<Arc<SongData>> {
                let (mix, inst) = match &song.audio {
                    Some(a) => {
                        let (mix, inst, from) = decode(&dir.join(a))?;
                        (audio::resample(&mix, from, rate), inst.map(|x| audio::resample(&x, from, rate)))
                    }
                    None => (Vec::new(), None),
                };
                let backing = match &song.midi {
                    Some(m) => {
                        let tracks = melody::read_midi(&dir.join(m))?;
                        let mut all: Vec<Note> = tracks.iter().filter(|t| !t.drums).flat_map(|t| t.notes.iter().copied()).collect();
                        all.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
                        all
                    }
                    None => Vec::new(),
                };
                let len = if mix.is_empty() { (song.secs * rate as f64) as usize } else { mix.len() };
                Ok(Arc::new(SongData { mix, inst, melody: song.melody.clone(), backing, len, rate }))
            })();
            let _ = tx.send(Job::Loaded(song.id.clone(), r));
        });
        Ok(())
    }

    fn extract_melody(&mut self, id: &str) -> Result<()> {
        let i = self.find(id)?;
        let song = self.songs[i].clone();
        let audio_file = song.audio.clone().ok_or_else(|| anyhow!(tr!("vocoder.this_song_has_no_audio")))?;
        let path = self.dir(id).join(audio_file);
        let tx = self.jobs_tx.clone();
        std::thread::spawn(move || {
            let r = (|| -> Result<Vec<Note>> {
                let (mix, _, rate) = decode(&path)?;
                let ptx = tx.clone();
                let sid = song.id.clone();
                Ok(melody::extract(&mix, rate, &mut |p| {
                    let _ = ptx.send(Job::Progress(sid.clone(), p));
                }))
            })();
            let _ = tx.send(Job::Melody(song.id.clone(), r));
        });
        Ok(())
    }

    fn status(&self) -> Value {
        let pos = self.p.position();
        let song = self.loaded.as_ref().and_then(|id| self.songs.iter().find(|s| &s.id == id));
        let secs = pos / self.rate as f64;
        let bands: Vec<f32> = self.p.bands_env[..self.p.bands.load(Ordering::Relaxed) as usize].iter().map(|a| f32::from_bits(a.load(Ordering::Relaxed))).collect();
        let la = self.p.loop_a.load(Ordering::Relaxed);
        let lb = self.p.loop_b.load(Ordering::Relaxed);
        json!({
            "song": self.loaded, "playing": self.p.playing.load(Ordering::Relaxed), "pos": secs,
            "secs": song.map_or(0.0, |s| s.secs), "bands": bands,
            "pitch": f(&self.p.pitch), "target": f(&self.p.target),
            "loop": if la != NONE && lb != NONE { json!([la as f64 / self.rate as f64, lb as f64 / self.rate as f64]) } else { Value::Null },
        })
    }

    fn set_playing(&mut self, on: bool) -> Result<()> {
        if on && self.loaded.is_none() {
            bail!(tr!("vocoder.pick_song_first"));
        }
        self.p.playing.store(on, Ordering::Relaxed);
        Ok(())
    }
}

impl Module for Vocoder {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        "Vocoder"
    }

    fn actions(&self, _settings: &Value) -> Vec<ActionInfo> {
        vec![
            ActionInfo::new(ID, "vocoder.toggle", &tr!("vocoder.vocoder_play_pause_song"), false),
            ActionInfo::new(ID, "vocoder.restart", &tr!("vocoder.vocoder_restart_song"), false),
            ActionInfo::new(ID, "vocoder.next", &tr!("vocoder.vocoder_next_song"), false),
            ActionInfo::new(ID, "vocoder.hold", &tr!("vocoder.vocoder_play_while_held"), true),
        ]
    }

    fn buses(&mut self) -> Vec<(BusInfo, Box<dyn Node>)> {
        let (tx, rx) = RingBuffer::new(8);
        let (ttx, trx) = RingBuffer::new(8);
        self.tx = Some(tx);
        self.trash = Some(trx);
        self.p.playing.store(false, Ordering::Relaxed);
        let was = self.loaded.take();
        let (mtx, mrx) = RingBuffer::new(ditto_engine::graph::MAX_BLOCK * 2);
        let node = VocoderNode::new(self.p.clone(), rx, ttx, mtx);
        // Reload the song for the new engine (sample rate may differ).
        if let Some(id) = was {
            let _ = self.load(&id);
        }
        vec![
            (BusInfo { id: "vocoder".into(), name: tr!("vocoder.bus_vocoder"), default: BusState { gain_db: 0.0, mute: false, to_mic: true, to_ear: true, to_voc: false } }, Box::new(node)),
            (BusInfo { id: "vocoder.music".into(), name: tr!("vocoder.bus_song"), default: BusState { gain_db: -3.0, mute: false, to_mic: true, to_ear: true, to_voc: false } }, Box::new(MusicNode { rx: mrx })),
        ]
    }

    fn on_engine_started(&mut self, sample_rate: u32) {
        self.rate = sample_rate;
    }

    fn on_action(&mut self, action: &str, pressed: bool, ctx: &mut ModuleCtx) {
        let r: Result<()> = (|| {
            match (action, pressed) {
                ("vocoder.toggle", true) => {
                    let on = !self.p.playing.load(Ordering::Relaxed);
                    self.set_playing(on)?;
                }
                ("vocoder.restart", true) => {
                    self.p.seek.store(0, Ordering::Relaxed);
                    self.set_playing(true)?;
                }
                ("vocoder.hold", p) => self.set_playing(p)?,
                ("vocoder.next", true) => {
                    if self.songs.is_empty() {
                        bail!(tr!("vocoder.no_songs_yet"));
                    }
                    let i = self.loaded.as_ref().and_then(|id| self.songs.iter().position(|s| &s.id == id)).map_or(0, |i| (i + 1) % self.songs.len());
                    let id = self.songs[i].id.clone();
                    ctx.toast(tr!("vocoder.song_toast", title = self.songs[i].title));
                    self.load(&id)?;
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = r {
            ctx.toast(e.to_string());
        }
    }

    fn call(&mut self, cmd: &str, args: Value, ctx: &mut ModuleCtx) -> Result<Value> {
        let mut cfg = Self::cfg(ctx);
        let id_arg = || -> Result<String> { args.get("id").and_then(Value::as_str).map(str::to_string).ok_or_else(|| anyhow!(tr!("vocoder.missing_id"))) };
        Ok(match cmd {
            "list" => json!(self.songs.iter().map(|s| self.view(s)).collect::<Vec<_>>()),
            "settings" => json!(cfg),
            "set_settings" => {
                let mut cur = serde_json::to_value(&cfg)?;
                if let (Some(c), Some(patch)) = (cur.as_object_mut(), args.as_object()) {
                    for (k, v) in patch {
                        c.insert(k.clone(), v.clone());
                    }
                }
                cfg = serde_json::from_value(cur)?;
                self.p.apply(&cfg);
                *ctx.settings = serde_json::to_value(&cfg)?;
                json!(cfg)
            }
            "import" => {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let files = rfd::FileDialog::new().set_title(tr!("vocoder.import_dialog_title")).add_filter(tr!("vocoder.song_files"), &["wav", "mp3", "ogg", "flac", "mid", "midi"]).pick_files();
                    let _ = tx.send(files.unwrap_or_default());
                });
                self.imports = Some(rx);
                Value::Null
            }
            "import_paths" => {
                let paths: Vec<PathBuf> = serde_json::from_value(args.get("paths").cloned().unwrap_or(Value::Null))?;
                json!(self.import(paths, ctx)?)
            }
            "select" => {
                let id = id_arg()?;
                self.set_playing(false).ok();
                self.load(&id)?;
                cfg.last_song = Some(id);
                *ctx.settings = serde_json::to_value(&cfg)?;
                Value::Null
            }
            "tracks" => {
                let i = self.find(&id_arg()?)?;
                let mut s = self.songs[i].clone();
                let current = s.midi_track;
                let tracks = self.apply_midi(&mut s, current)?;
                json!(tracks.iter().map(|t| json!({ "index": t.index, "name": t.name, "notes": t.notes.len(), "avg_key": t.avg_key(), "drums": t.drums })).collect::<Vec<_>>())
            }
            "set_track" => {
                let i = self.find(&id_arg()?)?;
                let mut s = self.songs[i].clone();
                self.apply_midi(&mut s, args.get("track").and_then(Value::as_u64).map(|t| t as usize))?;
                self.save_song(&s)?;
                self.songs[i] = s;
                if self.loaded.as_deref() == Some(&self.songs[i].id) {
                    let id = self.songs[i].id.clone();
                    self.load(&id)?;
                }
                ctx.emit("songs", Value::Null);
                Value::Null
            }
            "attach_midi" => {
                let i = self.find(&id_arg()?)?;
                let path: PathBuf = serde_json::from_value(args.get("path").cloned().unwrap_or(Value::Null))?;
                let mut s = self.songs[i].clone();
                std::fs::copy(&path, self.dir(&s.id).join("melody.mid"))?;
                s.midi = Some("melody.mid".into());
                self.apply_midi(&mut s, None)?;
                self.save_song(&s)?;
                self.songs[i] = s;
                ctx.emit("songs", Value::Null);
                Value::Null
            }
            "extract_melody" => {
                self.extract_melody(&id_arg()?)?;
                Value::Null
            }
            "melody" => {
                let i = self.find(&id_arg()?)?;
                json!(self.songs[i].melody)
            }
            "rename" => {
                let i = self.find(&id_arg()?)?;
                if let Some(t) = args.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    self.songs[i].title = t.to_string();
                    self.save_song(&self.songs[i])?;
                }
                ctx.emit("songs", Value::Null);
                Value::Null
            }
            "delete" => {
                let id = id_arg()?;
                let i = self.find(&id)?;
                if self.loaded.as_deref() == Some(&id) {
                    self.p.playing.store(false, Ordering::Relaxed);
                }
                self.songs.remove(i);
                std::fs::remove_dir_all(self.dir(&id)).ok();
                ctx.emit("songs", Value::Null);
                Value::Null
            }
            "play" => {
                self.set_playing(true)?;
                Value::Null
            }
            "pause" => {
                self.set_playing(false)?;
                Value::Null
            }
            "toggle" => {
                let on = !self.p.playing.load(Ordering::Relaxed);
                self.set_playing(on)?;
                json!(on)
            }
            "seek" => {
                let secs = args.get("secs").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
                let samples = (secs * self.rate as f64) as u64;
                self.p.seek.store(samples, Ordering::Relaxed);
                self.p.pos.store((samples as f64).to_bits(), Ordering::Relaxed);
                Value::Null
            }
            "set_loop" => {
                let a = args.get("a").and_then(Value::as_f64);
                let b = args.get("b").and_then(Value::as_f64);
                match (a, b) {
                    (Some(a), Some(b)) if b > a + 0.1 => {
                        self.p.loop_a.store((a * self.rate as f64) as u64, Ordering::Relaxed);
                        self.p.loop_b.store((b * self.rate as f64) as u64, Ordering::Relaxed);
                    }
                    _ => {
                        self.p.loop_a.store(NONE, Ordering::Relaxed);
                        self.p.loop_b.store(NONE, Ordering::Relaxed);
                    }
                }
                Value::Null
            }
            "status" => self.status(),
            other => bail!(tr!("vocoder.vocoder_unknown_command_other", other = other)),
        })
    }

    fn tick(&mut self, ctx: &mut ModuleCtx) {
        if !self.applied {
            self.applied = true;
            let cfg = Self::cfg(ctx);
            self.p.apply(&cfg);
            if let Some(id) = cfg.last_song {
                if self.songs.iter().any(|s| s.id == id) && self.loaded.is_none() && self.loading.is_none() {
                    let _ = self.load(&id);
                }
            }
        }
        if let Some(t) = &mut self.trash {
            while t.pop().is_ok() {}
        }
        while let Ok(job) = self.jobs.try_recv() {
            match job {
                Job::Loaded(id, Ok(data)) => {
                    if self.loading.as_deref() == Some(&id) {
                        self.loading = None;
                    }
                    if let Some(tx) = &mut self.tx {
                        if tx.push(Cmd::Load(data)).is_ok() {
                            self.loaded = Some(id);
                            self.p.pos.store(0f64.to_bits(), Ordering::Relaxed);
                        }
                    }
                    ctx.emit("songs", Value::Null);
                }
                Job::Loaded(id, Err(e)) => {
                    if self.loading.as_deref() == Some(&id) {
                        self.loading = None;
                    }
                    ctx.toast(tr!("vocoder.couldnt_load_song_error", error = e));
                    ctx.emit("songs", Value::Null);
                }
                Job::Melody(id, r) => match r {
                    Ok(notes) => {
                        if let Ok(i) = self.find(&id) {
                            let n = notes.len();
                            self.songs[i].melody = notes;
                            self.songs[i].melody_source = "audio".into();
                            let _ = self.save_song(&self.songs[i]);
                            ctx.toast(if n > 0 { tr!("vocoder.found_melody_notes", count = n) } else { tr!("vocoder.no_clear_melody") });
                            if self.loaded.as_deref() == Some(&id) {
                                let _ = self.load(&id);
                            }
                        }
                        ctx.emit("songs", Value::Null);
                    }
                    Err(e) => ctx.toast(tr!("vocoder.melody_search_failed_error", error = e)),
                },
                Job::Progress(id, p) => ctx.emit("melody_progress", json!({ "id": id, "progress": p })),
            }
        }
        if let Some(rx) = &self.imports {
            if let Ok(paths) = rx.try_recv() {
                self.imports = None;
                if !paths.is_empty() {
                    match self.import(paths, ctx) {
                        Ok(Some(id)) => {
                            let _ = self.load(&id);
                        }
                        Ok(None) => {}
                        Err(e) => ctx.toast(tr!("vocoder.import_failed_error", error = e)),
                    }
                }
            }
        }
        let since = self.last_emit.elapsed().as_millis();
        if (self.p.playing.load(Ordering::Relaxed) && since >= 80) || since > 1000 {
            let s = self.status();
            ctx.emit("status", s);
            self.last_emit = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_plays_song_and_vocodes() {
        let p = Params::new();
        p.apply(&VocSettings { mode: Mode::Synth, backing: MusicSource::None, gate: false, ..Default::default() });
        let (mut tx, rx) = RingBuffer::new(4);
        let (ttx, _trx) = RingBuffer::new(4);
        let (mtx, _mrx) = RingBuffer::new(1 << 16);
        let mut node = VocoderNode::new(p.clone(), rx, ttx, mtx);
        node.prepare(48_000.0);
        let melody = vec![Note { start: 0.0, end: 2.0, key: 57, vel: 100 }];
        let _ = tx.push(Cmd::Load(Arc::new(SongData { mix: Vec::new(), inst: None, melody, backing: Vec::new(), len: 96_000, rate: 48_000 })));
        let voice: Vec<f32> = (0..480).map(|i| 0.3 * (i as f32 * 150.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
        node.observe(&voice, &voice);
        assert!(node.voice_open(), "not playing yet");
        p.playing.store(true, Ordering::Relaxed);
        assert!(!node.voice_open(), "replaces the voice while playing");
        let mut peak = 0.0f32;
        for _ in 0..50 {
            node.observe(&voice, &voice);
            let mut out = vec![0.0; 480];
            assert!(node.render(&mut out));
            peak = peak.max(out.iter().fold(0.0, |m, s| m.max(s.abs())));
        }
        assert!(peak > 0.02, "vocoder output {peak}");
        assert_eq!(f(&p.target), 57.0);
        let pos = p.position();
        assert!((pos - 24_000.0).abs() < 10.0, "pos {pos}");
    }

    #[test]
    fn voc_buses_are_vocoded_in_every_mode_while_a_song_plays() {
        for mode in [Mode::Classic, Mode::Synth, Mode::Follow] {
            let p = Params::new();
            p.apply(&VocSettings { mode, backing: MusicSource::None, gate: false, ..Default::default() });
            let (mut tx, rx) = RingBuffer::new(4);
            let (ttx, _trx) = RingBuffer::new(4);
            let (mtx, _mrx) = RingBuffer::new(1 << 16);
            let mut node = VocoderNode::new(p.clone(), rx, ttx, mtx);
            node.prepare(48_000.0);
            let melody = vec![Note { start: 0.0, end: 4.0, key: 57, vel: 100 }];
            let mix: Vec<f32> = (0..192_000).map(|i| 0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
            let _ = tx.push(Cmd::Load(Arc::new(SongData { mix, inst: None, melody, backing: Vec::new(), len: 192_000, rate: 48_000 })));
            let silence = vec![0.0f32; 480];
            let clip: Vec<f32> = (0..480).map(|i| 0.3 * (i as f32 * 150.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
            node.observe(&silence, &silence);
            assert!(!node.takes_send(), "{mode:?}: nothing is taken before a song plays");
            p.playing.store(true, Ordering::Relaxed);
            assert!(node.takes_send(), "{mode:?}: VOC buses go through the vocoder while it plays");
            // You're silent; only a VOC bus (a clip) is coming in.
            let mut peak = 0.0f32;
            for _ in 0..50 {
                node.observe(&silence, &silence);
                node.sidechain(&clip);
                let mut out = vec![0.0; 480];
                assert!(node.render(&mut out));
                peak = peak.max(out.iter().fold(0.0, |m, s| m.max(s.abs())));
            }
            assert!(peak > 0.02, "{mode:?}: the clip is vocoded, output {peak}");
        }
    }

    #[test]
    fn song_stops_at_the_end_and_loops() {
        let p = Params::new();
        p.apply(&VocSettings { backing: MusicSource::Song, ..Default::default() });
        let (mut tx, rx) = RingBuffer::new(4);
        let (ttx, _trx) = RingBuffer::new(4);
        let (mtx, _mrx) = RingBuffer::new(1 << 16);
        let mut node = VocoderNode::new(p.clone(), rx, ttx, mtx);
        node.prepare(48_000.0);
        let _ = tx.push(Cmd::Load(Arc::new(SongData { mix: vec![0.1; 4800], inst: None, melody: Vec::new(), backing: Vec::new(), len: 4800, rate: 48_000 })));
        node.observe(&[0.0; 480], &[0.0; 480]);
        p.loop_a.store(0, Ordering::Relaxed);
        p.loop_b.store(2400, Ordering::Relaxed);
        p.playing.store(true, Ordering::Relaxed);
        for _ in 0..30 {
            let mut out = vec![0.0; 480];
            node.render(&mut out);
        }
        assert!(p.playing.load(Ordering::Relaxed), "looping keeps playing");
        assert!(p.position() < 2400.0);
        p.loop_a.store(NONE, Ordering::Relaxed);
        p.loop_b.store(NONE, Ordering::Relaxed);
        for _ in 0..30 {
            let mut out = vec![0.0; 480];
            node.render(&mut out);
        }
        assert!(!p.playing.load(Ordering::Relaxed), "stops at the end");
    }
}
