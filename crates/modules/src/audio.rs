//! Audio building blocks shared by modules:
//! - [`Player`]: plays clips on a bus, with fades, delays and crossfades.
//! - [`Tap`]: streams the mic to the host thread and keeps a rolling history.
//! - clip clean-up (trim, normalize, waveform peaks) and file I/O.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use ditto_engine::Node;
use rtrb::{Consumer, Producer, RingBuffer};
use ditto_strings::tr;

pub type Samples = Arc<Vec<f32>>;

// ------------------------------------------------------------ player

/// One clip playing (or waiting to start) on a [`Player`].
pub struct Voice {
    pub id: u64,
    pub data: Samples,
    pub gain: f32,
    /// Samples of silence before it starts (used to queue sentences).
    pub delay: usize,
    /// Mixed into the live voice before the effect chain instead of the bus.
    pub through_fx: bool,
    pub fade_in: usize,
    pub fade_out: usize,
    /// Playback rate (1.0 = normal). Values other than 1 change pitch, like tape.
    pub rate: f64,
    pos: f64,
    stopping: Option<usize>,
}

impl Voice {
    pub fn new(id: u64, data: Samples) -> Self {
        Self { id, data, gain: 1.0, delay: 0, through_fx: false, fade_in: 0, fade_out: 0, rate: 1.0, pos: 0.0, stopping: None }
    }

    /// Length in output samples, including the delay.
    pub fn span(&self) -> usize {
        self.delay + (self.data.len() as f64 / self.rate).ceil() as usize
    }

    /// Mixes the next block into `out`. Returns false once finished.
    fn mix(&mut self, out: &mut [f32]) -> bool {
        let len = self.data.len();
        let stop_len = 256usize;
        for o in out.iter_mut() {
            if self.stopping == Some(0) {
                return false;
            }
            if self.delay > 0 {
                self.delay -= 1;
                continue;
            }
            let i = self.pos as usize;
            if i + 1 >= len {
                return false;
            }
            let frac = (self.pos - i as f64) as f32;
            let s = self.data[i] + (self.data[i + 1] - self.data[i]) * frac;
            let mut g = self.gain;
            if self.fade_in > 0 && i < self.fade_in {
                g *= i as f32 / self.fade_in as f32;
            }
            let left = len - i;
            if self.fade_out > 0 && left < self.fade_out {
                g *= left as f32 / self.fade_out as f32;
            }
            if let Some(n) = &mut self.stopping {
                g *= *n as f32 / stop_len as f32;
                *n -= 1;
            }
            *o += s * g;
            self.pos += self.rate;
        }
        true
    }
}

pub enum PlayCmd {
    Play(Voice),
    Stop(u64),
    StopAll,
    /// Jump a voice to a position (in its own samples).
    Seek(u64, f64),
}

const MAX_VOICES: usize = 64;

/// Host-side handle of a player node.
pub struct Player {
    tx: Producer<PlayCmd>,
    done: Consumer<Voice>,
    active: Arc<AtomicUsize>,
    pos: Arc<Positions>,
}

/// Where each playing voice is, written by the audio thread for the UI.
/// Pairs of (voice id, position in samples; u64::MAX while still waiting).
struct Positions {
    slots: [(AtomicU64, AtomicU64); MAX_VOICES],
    count: AtomicUsize,
}

/// The audio-thread half, added to the graph as a bus.
pub struct PlayerNode {
    rx: Consumer<PlayCmd>,
    done: Producer<Voice>,
    voices: Vec<Voice>,
    active: Arc<AtomicUsize>,
    pos: Arc<Positions>,
}

impl Player {
    pub fn new() -> (Player, PlayerNode) {
        let (tx, rx) = RingBuffer::new(256);
        let (done_tx, done) = RingBuffer::new(512);
        let active = Arc::new(AtomicUsize::new(0));
        let pos = Arc::new(Positions { slots: std::array::from_fn(|_| (AtomicU64::new(0), AtomicU64::new(0))), count: AtomicUsize::new(0) });
        (
            Player { tx, done, active: active.clone(), pos: pos.clone() },
            PlayerNode { rx, done: done_tx, voices: Vec::with_capacity(MAX_VOICES), active, pos },
        )
    }

    pub fn seek(&mut self, id: u64, sample: f64) {
        let _ = self.tx.push(PlayCmd::Seek(id, sample.max(0.0)));
    }

    /// (voice id, position in samples) of voices that have started playing.
    pub fn positions(&self) -> Vec<(u64, u64)> {
        let n = self.pos.count.load(Ordering::Relaxed).min(MAX_VOICES);
        (0..n)
            .map(|i| (self.pos.slots[i].0.load(Ordering::Relaxed), self.pos.slots[i].1.load(Ordering::Relaxed)))
            .filter(|(_, p)| *p != u64::MAX)
            .collect()
    }

    pub fn play(&mut self, v: Voice) -> Result<()> {
        self.tx.push(PlayCmd::Play(v)).map_err(|_| anyhow!(tr!("audio.player_queue_is_full")))
    }

    pub fn stop(&mut self, id: u64) {
        let _ = self.tx.push(PlayCmd::Stop(id));
    }

    pub fn stop_all(&mut self) {
        let _ = self.tx.push(PlayCmd::StopAll);
    }

    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    /// Ids of voices that finished since the last call. Frees their audio here,
    /// off the audio thread.
    pub fn finished(&mut self) -> Vec<u64> {
        let mut v = Vec::new();
        while let Ok(voice) = self.done.pop() {
            v.push(voice.id);
        }
        v
    }
}

impl PlayerNode {
    fn apply(&mut self) {
        while let Ok(cmd) = self.rx.pop() {
            match cmd {
                PlayCmd::Play(v) => {
                    if self.voices.len() < MAX_VOICES {
                        self.voices.push(v);
                    } else {
                        let _ = self.done.push(v);
                    }
                }
                PlayCmd::Stop(id) => {
                    for v in &mut self.voices {
                        if v.id == id && v.stopping.is_none() {
                            v.stopping = Some(if v.delay > 0 { 0 } else { 256 });
                        }
                    }
                }
                PlayCmd::Seek(id, at) => {
                    for v in &mut self.voices {
                        if v.id == id && v.stopping.is_none() {
                            v.delay = 0;
                            v.pos = at.min(v.data.len().saturating_sub(2) as f64);
                        }
                    }
                }
                PlayCmd::StopAll => {
                    for v in &mut self.voices {
                        if v.stopping.is_none() {
                            v.stopping = Some(if v.delay > 0 { 0 } else { 256 });
                        }
                    }
                }
            }
        }
    }

    fn mix(&mut self, out: &mut [f32], through_fx: bool) -> bool {
        let mut any = false;
        let mut i = 0;
        while i < self.voices.len() {
            if self.voices[i].through_fx != through_fx {
                i += 1;
                continue;
            }
            any = true;
            if self.voices[i].mix(out) {
                i += 1;
            } else {
                let v = self.voices.swap_remove(i);
                // If the host is not draining, keep it rather than free here.
                if let Err(rtrb::PushError::Full(v)) = self.done.push(v) {
                    std::mem::forget(v);
                }
            }
        }
        any
    }
}

impl Node for PlayerNode {
    fn pre_chain(&mut self, voice: &mut [f32]) {
        self.apply();
        self.mix(voice, true);
    }

    fn render(&mut self, out: &mut [f32]) -> bool {
        let any = self.mix(out, false);
        self.active.store(self.voices.len(), Ordering::Relaxed);
        for (i, v) in self.voices.iter().enumerate() {
            self.pos.slots[i].0.store(v.id, Ordering::Relaxed);
            self.pos.slots[i].1.store(if v.delay > 0 { u64::MAX } else { v.pos as u64 }, Ordering::Relaxed);
        }
        self.pos.count.store(self.voices.len(), Ordering::Relaxed);
        any
    }
}

// ------------------------------------------------------------ tap

/// Host-side end of a mic tap: drains audio and keeps a rolling history.
pub struct Tap {
    rx: Consumer<f32>,
    history: VecDeque<f32>,
    history_cap: usize,
    /// Samples received since the tap was made.
    pub total: u64,
    take: Option<Vec<f32>>,
    take_cap: usize,
    pub dropped: usize,
}

/// Audio-thread end: copies the raw mic (or processed voice) into the ring.
pub struct TapNode {
    tx: Producer<f32>,
    processed: Arc<AtomicBool>,
    dropped: Arc<AtomicUsize>,
    open: Arc<AtomicBool>,
    off_mic: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct TapControl {
    /// Tap the processed voice instead of the raw mic.
    pub processed: Arc<AtomicBool>,
    /// Silence the live voice while false (used by Time-Warp hold).
    pub voice_open: Arc<AtomicBool>,
    /// Keep the live voice off the mic (you still hear it) while true.
    pub off_mic: Arc<AtomicBool>,
    dropped: Arc<AtomicUsize>,
}

impl TapControl {
    pub fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl Tap {
    /// `history_secs` of audio are kept at `rate` (approximate until the
    /// engine reports its real rate).
    pub fn new(history_secs: f32, rate: u32) -> (Tap, TapNode, TapControl) {
        let (tx, rx) = RingBuffer::new(192_000);
        let ctl = TapControl { processed: Arc::new(AtomicBool::new(false)), voice_open: Arc::new(AtomicBool::new(true)), off_mic: Arc::new(AtomicBool::new(false)), dropped: Arc::new(AtomicUsize::new(0)) };
        let cap = (history_secs * rate as f32) as usize;
        (
            Tap { rx, total: 0, history: VecDeque::with_capacity(cap), history_cap: cap, take: None, take_cap: 120 * rate as usize, dropped: 0 },
            TapNode { tx, processed: ctl.processed.clone(), dropped: ctl.dropped.clone(), open: ctl.voice_open.clone(), off_mic: ctl.off_mic.clone() },
            ctl,
        )
    }

    pub fn set_rate(&mut self, history_secs: f32, rate: u32) {
        self.history_cap = (history_secs * rate as f32) as usize;
        self.take_cap = 120 * rate as usize;
        while self.history.len() > self.history_cap {
            self.history.pop_front();
        }
    }

    /// Moves everything the audio thread produced into history (and the take).
    pub fn drain(&mut self) {
        let n = self.rx.slots();
        if n == 0 {
            return;
        }
        if let Ok(chunk) = self.rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            self.total += (a.len() + b.len()) as u64;
            for s in a.iter().chain(b) {
                if self.history.len() == self.history_cap {
                    self.history.pop_front();
                }
                self.history.push_back(*s);
            }
            if let Some(t) = &mut self.take {
                if t.len() < self.take_cap {
                    t.extend_from_slice(a);
                    t.extend_from_slice(b);
                }
            }
            chunk.commit_all();
        }
    }

    /// Starts a take that begins `preroll` samples in the past.
    pub fn start_take(&mut self, preroll: usize) {
        self.drain();
        let n = preroll.min(self.history.len());
        let start = self.history.len() - n;
        self.take = Some(self.history.range(start..).copied().collect());
    }

    pub fn recording(&self) -> bool {
        self.take.is_some()
    }

    pub fn take_len(&self) -> usize {
        self.take.as_ref().map_or(0, Vec::len)
    }

    pub fn stop_take(&mut self) -> Option<Vec<f32>> {
        self.drain();
        self.take.take()
    }

    /// The last `n` samples of history.
    pub fn last(&mut self, n: usize) -> Vec<f32> {
        self.drain();
        let n = n.min(self.history.len());
        self.history.range(self.history.len() - n..).copied().collect()
    }

    /// Current level of the newest audio, for a record meter.
    pub fn level(&self, n: usize) -> f32 {
        let n = n.min(self.history.len());
        self.history.range(self.history.len() - n..).fold(0.0f32, |m, s| m.max(s.abs()))
    }
}

impl Node for TapNode {
    fn observe(&mut self, raw: &[f32], voice: &[f32]) {
        let src = if self.processed.load(Ordering::Relaxed) { voice } else { raw };
        let n = src.len().min(self.tx.slots());
        if n < src.len() {
            self.dropped.fetch_add(src.len() - n, Ordering::Relaxed);
        }
        if let Ok(mut chunk) = self.tx.write_chunk(n) {
            let (a, b) = chunk.as_mut_slices();
            a.copy_from_slice(&src[..a.len()]);
            b.copy_from_slice(&src[a.len()..n]);
            chunk.commit_all();
        }
    }

    fn voice_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    fn voice_to_mic(&self) -> bool {
        !self.off_mic.load(Ordering::Relaxed)
    }
}

// ------------------------------------------------------------ clean-up

fn window_rms(x: &[f32], win: usize) -> Vec<f32> {
    x.chunks(win.max(1)).map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt()).collect()
}

pub fn to_db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// The range of `x` that holds speech, with a little padding. None if silent.
///
/// Works from the room's own noise floor rather than a fixed level, and
/// ignores short bursts (the click of the record key, a desk bump), so a
/// noisy mic or a keypress at either end doesn't stop the trim.
pub fn voiced_range(x: &[f32], rate: u32) -> Option<std::ops::Range<usize>> {
    let win = (rate as usize / 100).max(1); // 10 ms
    let rms = window_rms(x, win);
    let loudest = rms.iter().cloned().fold(0.0f32, f32::max);
    if rms.is_empty() || to_db(loudest) < -50.0 {
        return None;
    }
    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted[sorted.len() / 10];
    // 12 dB over the room, at least 26 dB under the peak, never past -55 dBFS.
    let thresh = (floor * 4.0).max(loudest * 0.05).min(loudest * 0.3).max(10f32.powf(-55.0 / 20.0));
    // Runs of loud windows, joined across short gaps (pauses inside a phrase).
    let join = 15; // 150 ms
    let mut runs: Vec<(usize, usize, usize)> = Vec::new(); // (start, end, loud windows)
    for (i, r) in rms.iter().enumerate() {
        if *r <= thresh {
            continue;
        }
        match runs.last_mut() {
            Some(run) if i - run.1 <= join => {
                run.1 = i + 1;
                run.2 += 1;
            }
            _ => runs.push((i, i + 1, 1)),
        }
    }
    // A run needs 60 ms of sound to count as speech; clicks are shorter.
    let speech: Vec<_> = runs.iter().filter(|r| r.2 >= 6).collect();
    let (first, last) = match (speech.first(), speech.last()) {
        (Some(a), Some(b)) => (a.0, b.1),
        // Only something very short was said ("t"?): keep the loudest run.
        _ => runs.iter().max_by_key(|r| r.2).map(|r| (r.0, r.1))?,
    };
    let pre = rate as usize * 40 / 1000;
    let post = rate as usize * 90 / 1000;
    let start = (first * win).saturating_sub(pre);
    let end = (last * win + post).min(x.len());
    Some(start..end)
}

/// Trims silence at both ends and adds short fades. None if nothing was said.
pub fn trim(x: &[f32], rate: u32) -> Option<Vec<f32>> {
    let r = voiced_range(x, rate)?;
    let mut v = x[r].to_vec();
    let min_len = rate as usize / 12; // ~80 ms
    if v.len() < min_len {
        return None;
    }
    edge_fades(&mut v, rate);
    Some(v)
}

/// A 4 ms fade in and 20 ms fade out, so a cut never clicks.
pub fn edge_fades(v: &mut [f32], rate: u32) {
    let n = v.len();
    let fin = (rate as usize * 4 / 1000).min(n / 2);
    let fout = (rate as usize * 20 / 1000).min(n / 2);
    for (i, x) in v.iter_mut().take(fin).enumerate() {
        *x *= i as f32 / fin as f32;
    }
    for i in 0..fout {
        v[n - 1 - i] *= i as f32 / fout as f32;
    }
}

pub fn fade(v: &mut [f32], n: usize) {
    let n = n.min(v.len() / 2);
    let len = v.len();
    for i in 0..n {
        let g = i as f32 / n as f32;
        v[i] *= g;
        v[len - 1 - i] *= g;
    }
}

/// Sets the loudness of the voiced parts to `target_db` (RMS), keeping peaks
/// under -1 dBFS. Returns the gain applied, in dB.
pub fn normalize(v: &mut [f32], rate: u32, target_db: f32) -> f32 {
    let rms = window_rms(v, (rate as usize / 100).max(1));
    let loudest = rms.iter().cloned().fold(0.0f32, f32::max);
    let voiced: Vec<f32> = rms.into_iter().filter(|r| *r > loudest * 0.1).collect();
    if voiced.is_empty() {
        return 0.0;
    }
    let level = (voiced.iter().map(|r| r * r).sum::<f32>() / voiced.len() as f32).sqrt();
    let peak = v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let want = 10f32.powf(target_db / 20.0) / level.max(1e-9);
    let ceiling = 10f32.powf(-1.0 / 20.0) / peak.max(1e-9);
    let g = want.min(ceiling);
    for s in v.iter_mut() {
        *s *= g;
    }
    to_db(g)
}

/// `n` peak bars (0–255) for drawing a waveform.
pub fn peaks(x: &[f32], n: usize) -> Vec<u8> {
    if x.is_empty() {
        return vec![0; n];
    }
    let max = x.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-6);
    (0..n)
        .map(|i| {
            let a = i * x.len() / n;
            let b = ((i + 1) * x.len() / n).max(a + 1).min(x.len());
            let p = x[a..b].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            (p / max * 255.0).round() as u8
        })
        .collect()
}

/// Simple resampling (linear interpolation) for whole clips.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let step = from as f64 / to as f64;
    let n = (x.len() as f64 / step).floor() as usize;
    (0..n)
        .map(|i| {
            let p = i as f64 * step;
            let j = p as usize;
            let f = (p - j as f64) as f32;
            let a = x[j];
            let b = *x.get(j + 1).unwrap_or(&a);
            a + (b - a) * f
        })
        .collect()
}

/// Changes duration without changing pitch (WSOLA). `speed` 2.0 = twice as fast.
pub fn stretch(x: &[f32], rate: u32, speed: f32) -> Vec<f32> {
    if (speed - 1.0).abs() < 0.01 || x.len() < rate as usize / 10 {
        return x.to_vec();
    }
    let frame = (rate as f32 * 0.040) as usize & !1;
    let hop_out = frame / 2;
    let hop_in = hop_out as f32 * speed;
    let search = (rate as f32 * 0.010) as isize;
    let win: Vec<f32> = (0..frame).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / frame as f32).cos()).collect();
    let out_len = (x.len() as f32 / speed) as usize + frame * 2;
    let mut out = vec![0.0f32; out_len];
    let mut norm = vec![0.0f32; out_len];
    let max_start = x.len().saturating_sub(frame) as isize;
    let mut prev: isize = 0;
    let mut k = 0usize;
    let mut end = 0usize;
    loop {
        let out_pos = k * hop_out;
        if out_pos + frame > out_len {
            break;
        }
        let nominal = (k as f32 * hop_in) as isize;
        if nominal > max_start {
            break;
        }
        let pos = if k == 0 {
            0
        } else {
            // Pick the start whose first half best continues the previous frame.
            let target = prev + hop_out as isize;
            let lo = (nominal - search).max(0);
            let hi = (nominal + search).min(max_start);
            let mut best = nominal.clamp(0, max_start);
            let mut best_score = f32::MIN;
            if target >= 0 && target <= max_start {
                let t = &x[target as usize..target as usize + hop_out];
                let mut c = lo;
                while c <= hi {
                    let cand = &x[c as usize..c as usize + hop_out];
                    let mut dot = 0.0f32;
                    let mut energy = 1e-9f32;
                    let mut i = 0;
                    while i < hop_out {
                        dot += t[i] * cand[i];
                        energy += cand[i] * cand[i];
                        i += 2;
                    }
                    let score = dot / energy.sqrt();
                    if score > best_score {
                        best_score = score;
                        best = c;
                    }
                    c += 2;
                }
            }
            best
        };
        let src = &x[pos as usize..pos as usize + frame];
        for i in 0..frame {
            out[out_pos + i] += src[i] * win[i];
            norm[out_pos + i] += win[i];
        }
        end = out_pos + frame;
        prev = pos;
        k += 1;
    }
    out.truncate(end);
    for (o, n) in out.iter_mut().zip(&norm) {
        if *n > 1e-3 {
            *o /= n;
        }
    }
    out
}

/// Trims the ends and shortens pauses longer than `max_pause_ms`.
pub fn squeeze_silence(x: &[f32], rate: u32, max_pause_ms: u32) -> Vec<f32> {
    let Some(r) = voiced_range(x, rate) else { return Vec::new() };
    let x = &x[r];
    let win = (rate as usize / 100).max(1);
    let rms = window_rms(x, win);
    let loudest = rms.iter().cloned().fold(0.0f32, f32::max);
    let thresh = (loudest * 0.03).max(10f32.powf(-50.0 / 20.0));
    let keep_each_side = (max_pause_ms as usize / 10 / 2).max(1);
    let mut out = Vec::with_capacity(x.len());
    let mut i = 0;
    while i < rms.len() {
        if rms[i] > thresh {
            out.extend_from_slice(&x[i * win..((i + 1) * win).min(x.len())]);
            i += 1;
            continue;
        }
        let start = i;
        while i < rms.len() && rms[i] <= thresh {
            i += 1;
        }
        let n = i - start;
        if n <= keep_each_side * 2 {
            out.extend_from_slice(&x[start * win..(i * win).min(x.len())]);
        } else {
            let a = &x[start * win..(start + keep_each_side) * win];
            let b = &x[(i - keep_each_side) * win..(i * win).min(x.len())];
            out.extend_from_slice(a);
            let f = (rate as usize / 200).min(a.len()).min(b.len());
            let join = out.len() - f;
            for k in 0..f {
                let g = k as f32 / f as f32;
                out[join + k] = out[join + k] * (1.0 - g) + b[k] * g;
            }
            out.extend_from_slice(&b[f..]);
        }
    }
    out
}

// ------------------------------------------------------------ files

/// Writes mono 32-bit float WAV.
pub fn write_wav(path: &Path, x: &[f32], rate: u32) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut w = BufWriter::new(File::create(&tmp)?);
        let data_len = (x.len() * 4) as u32;
        w.write_all(b"RIFF")?;
        w.write_all(&(36 + data_len).to_le_bytes())?;
        w.write_all(b"WAVEfmt ")?;
        w.write_all(&16u32.to_le_bytes())?;
        w.write_all(&3u16.to_le_bytes())?; // IEEE float
        w.write_all(&1u16.to_le_bytes())?; // mono
        w.write_all(&rate.to_le_bytes())?;
        w.write_all(&(rate * 4).to_le_bytes())?;
        w.write_all(&4u16.to_le_bytes())?;
        w.write_all(&32u16.to_le_bytes())?;
        w.write_all(b"data")?;
        w.write_all(&data_len.to_le_bytes())?;
        for s in x {
            w.write_all(&s.to_le_bytes())?;
        }
        w.flush()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Decodes any supported audio file (WAV, MP3, OGG Vorbis, FLAC) to mono.
pub fn read_audio(path: &Path) -> Result<(Vec<f32>, u32)> {
    let (l, r, rate) = read_audio_stereo(path)?;
    Ok(match r {
        Some(r) => (l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect(), rate),
        None => (l, rate),
    })
}

/// Decodes to (left, right if stereo, rate). Files with more than two
/// channels are folded down to two.
pub fn read_audio_stereo(path: &Path) -> Result<(Vec<f32>, Option<Vec<f32>>, u32)> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error as SymErr;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = File::open(path).with_context(|| format!("can't open {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| anyhow!(tr!("audio.unsupported_audio_file_error", error = e)))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or_else(|| anyhow!(tr!("audio.no_audio_track")))?;
    let track_id = track.id;
    let rate = track.codec_params.sample_rate.unwrap_or(48_000);
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| anyhow!(tr!("audio.cant_decode_error", error = e)))?;
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut stereo = false;
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymErr::IoError(_)) | Err(SymErr::ResetRequired) => break,
            Err(e) => return Err(anyhow!(tr!("audio.read_error_error", error = e))),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymErr::DecodeError(_)) => continue,
            Err(e) => return Err(anyhow!(tr!("audio.decode_error_error", error = e))),
        };
        let spec = *decoded.spec();
        let chans = spec.channels.count().max(1);
        let b = buf.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if b.capacity() < decoded.capacity() * chans {
            *b = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        b.copy_interleaved_ref(decoded);
        if chans == 1 {
            left.extend_from_slice(b.samples());
        } else {
            stereo = true;
            for frame in b.samples().chunks(chans) {
                // Extra channels (centre, surround) are split between both sides.
                let extra: f32 = frame[2..].iter().sum::<f32>() * 0.5;
                left.push(frame[0] + extra);
                right.push(frame[1] + extra);
            }
        }
    }
    Ok((left, stereo.then_some(right), rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| amp * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin()).collect()
    }

    #[test]
    fn trim_ignores_room_noise_and_key_clicks() {
        let rate = 48000;
        let n = rate as usize * 3;
        // Hiss at -45 dBFS, a key click at both ends, half a second of "speech" in the middle.
        let mut seed = 1u32;
        let mut x: Vec<f32> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.02
            })
            .collect();
        for i in 0..240 {
            x[2400 + i] += 0.6 * if i % 2 == 0 { 1.0 } else { -1.0 };
            x[n - 4800 + i] += 0.6 * if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        let s0 = rate as usize;
        for i in 0..rate as usize / 2 {
            x[s0 + i] += 0.3 * (i as f32 * 0.04).sin() * (1.0 + 0.5 * (i as f32 * 0.0007).sin());
        }
        let t = trim(&x, rate).unwrap();
        let secs = t.len() as f32 / rate as f32;
        assert!((0.5..0.7).contains(&secs), "trimmed to {secs}s");
    }

    #[test]
    fn trims_silence_and_rejects_empty_takes() {
        let rate = 48_000;
        let mut x = vec![0.0005f32; rate as usize];
        x.extend(tone(rate, 0.5, 0.3));
        x.extend(vec![0.0; rate as usize]);
        let t = trim(&x, rate).unwrap();
        let secs = t.len() as f32 / rate as f32;
        assert!((0.5..0.75).contains(&secs), "trimmed to {secs}s");
        assert!(trim(&vec![0.0001; rate as usize], rate).is_none());
    }

    #[test]
    fn normalizes_to_target() {
        let rate = 48_000;
        let mut x = tone(rate, 0.5, 0.01);
        normalize(&mut x, rate, -20.0);
        let rms = (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        assert!((to_db(rms) + 20.0).abs() < 0.5, "rms {}", to_db(rms));
        let mut loud = tone(rate, 0.5, 0.9);
        normalize(&mut loud, rate, -3.0);
        assert!(loud.iter().all(|s| s.abs() <= 0.892));
    }

    #[test]
    fn stretch_changes_length_but_not_pitch() {
        let rate = 48_000;
        let x = tone(rate, 1.0, 0.5);
        let fast = stretch(&x, rate, 2.0);
        let slow = stretch(&x, rate, 0.5);
        assert!((fast.len() as f32 / rate as f32 - 0.5).abs() < 0.06, "fast {}", fast.len());
        assert!((slow.len() as f32 / rate as f32 - 2.0).abs() < 0.1, "slow {}", slow.len());
        // Count zero crossings in the middle: same pitch means same rate of crossings.
        let zc = |v: &[f32]| v.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32 / v.len() as f32;
        let mid = |v: &[f32]| v[v.len() / 4..v.len() * 3 / 4].to_vec();
        let base = zc(&mid(&x));
        assert!((zc(&mid(&fast)) / base - 1.0).abs() < 0.05);
        assert!((zc(&mid(&slow)) / base - 1.0).abs() < 0.05);
    }

    #[test]
    fn squeeze_shortens_long_pauses() {
        let rate = 48_000;
        let mut x = tone(rate, 0.3, 0.3);
        x.extend(vec![0.0; rate as usize * 2]);
        x.extend(tone(rate, 0.3, 0.3));
        let y = squeeze_silence(&x, rate, 300);
        let secs = y.len() as f32 / rate as f32;
        assert!((0.8..1.2).contains(&secs), "squeezed to {secs}s");
    }

    #[test]
    fn wav_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        let x = tone(44_100, 0.1, 0.5);
        write_wav(&p, &x, 44_100).unwrap();
        let (y, rate) = read_audio(&p).unwrap();
        assert_eq!(rate, 44_100);
        assert_eq!(y.len(), x.len());
        assert!((y[100] - x[100]).abs() < 1e-6);
    }

    #[test]
    fn player_queues_with_delay_and_reports_done() {
        let (mut p, mut node) = Player::new();
        let mut v = Voice::new(7, Arc::new(vec![1.0; 100]));
        v.delay = 50;
        p.play(v).unwrap();
        let mut out = vec![0.0; 128];
        node.pre_chain(&mut vec![0.0; 128]);
        assert!(node.render(&mut out));
        assert_eq!(out[49], 0.0);
        assert_eq!(out[60], 1.0);
        let mut out = vec![0.0; 128];
        node.render(&mut out);
        node.render(&mut out);
        assert_eq!(p.finished(), vec![7]);
        assert_eq!(p.active(), 0);
    }

    #[test]
    fn tap_keeps_history_and_preroll() {
        let (mut tap, mut node, _ctl) = Tap::new(1.0, 1000);
        node.observe(&[0.5; 600], &[0.0; 600]);
        node.observe(&[0.25; 600], &[0.0; 600]);
        tap.drain();
        assert_eq!(tap.last(2000).len(), 1000);
        tap.start_take(100);
        node.observe(&[1.0; 10], &[0.0; 10]);
        let t = tap.stop_take().unwrap();
        assert_eq!(t.len(), 110);
        assert_eq!(t[0], 0.25);
        assert_eq!(t[109], 1.0);
    }
}
