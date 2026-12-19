//! The effects pack: dynamics, EQ, modulation, character and clean-up.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use ditto_engine::{Effect, ParamSpec, Params};

use crate::pitch::PitchShift;

macro_rules! meta {
    ($id:expr, $name:expr) => {
        fn id(&self) -> &str {
            $id
        }
        fn name(&self) -> &str {
            $name
        }
        fn params(&self) -> &Arc<Params> {
            &self.params
        }
    };
}

#[inline]
fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

#[inline]
fn to_db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

fn coef(ms: f32, sr: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * sr)).exp()
}

/// A biquad with any coefficients (shelves and peaks for the EQ).
#[derive(Clone, Copy, Default)]
struct Bq {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Bq {
    fn peak(sr: f32, f: f32, q: f32, gain_db: f32) -> [f32; 5] {
        let a = 10f32.powf(gain_db / 40.0);
        let w = TAU * f / sr;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        let a0 = 1.0 + alpha / a;
        [(1.0 + alpha * a) / a0, -2.0 * c / a0, (1.0 - alpha * a) / a0, -2.0 * c / a0, (1.0 - alpha / a) / a0]
    }
    fn shelf(sr: f32, f: f32, gain_db: f32, high: bool) -> [f32; 5] {
        let a = 10f32.powf(gain_db / 40.0);
        let w = TAU * f / sr;
        let (s, c) = w.sin_cos();
        let alpha = s / 2.0 * (2f32).sqrt();
        let sq = 2.0 * a.sqrt() * alpha;
        if high {
            let a0 = (a + 1.0) - (a - 1.0) * c + sq;
            [a * ((a + 1.0) + (a - 1.0) * c + sq) / a0, -2.0 * a * ((a - 1.0) + (a + 1.0) * c) / a0, a * ((a + 1.0) + (a - 1.0) * c - sq) / a0, 2.0 * ((a - 1.0) - (a + 1.0) * c) / a0, ((a + 1.0) - (a - 1.0) * c - sq) / a0]
        } else {
            let a0 = (a + 1.0) + (a - 1.0) * c + sq;
            [a * ((a + 1.0) - (a - 1.0) * c + sq) / a0, 2.0 * a * ((a - 1.0) - (a + 1.0) * c) / a0, a * ((a + 1.0) - (a - 1.0) * c - sq) / a0, -2.0 * ((a - 1.0) + (a + 1.0) * c) / a0, ((a + 1.0) + (a - 1.0) * c - sq) / a0]
        }
    }
    fn bandpass(sr: f32, f: f32, q: f32) -> [f32; 5] {
        let w = TAU * f.clamp(20.0, sr * 0.45) / sr;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        [alpha / a0, 0.0, -alpha / a0, -2.0 * w.cos() / a0, (1.0 - alpha) / a0]
    }
    fn set(&mut self, c: [f32; 5]) {
        self.b = [c[0], c[1], c[2]];
        self.a = [c[3], c[4]];
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Delay line with fractional reads.
struct Delay {
    buf: Vec<f32>,
    pos: usize,
}

impl Delay {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(4)], pos: 0 }
    }
    #[inline]
    fn push(&mut self, x: f32) {
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % self.buf.len();
    }
    /// Reads `d` samples back (d >= 1).
    #[inline]
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let r = self.pos as f32 - d.clamp(1.0, (n - 2) as f32);
        let r = if r < 0.0 { r + n as f32 } else { r };
        let i = r as usize;
        let f = r - i as f32;
        let a = self.buf[i % n];
        let b = self.buf[(i + 1) % n];
        a + (b - a) * f
    }
}

// ---------------------------------------------------------------- dynamics

pub struct Compressor {
    params: Arc<Params>,
    sr: f32,
    env_db: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("threshold", "Threshold", -60.0, 0.0, -20.0, "dB").primary(),
                ParamSpec::new("ratio", "Ratio", 1.0, 20.0, 4.0, ":1").primary(),
                ParamSpec::new("attack", "Attack", 0.1, 100.0, 5.0, "ms"),
                ParamSpec::new("release", "Release", 10.0, 1000.0, 120.0, "ms"),
                ParamSpec::new("makeup", "Makeup", 0.0, 24.0, 6.0, "dB"),
            ]),
            sr: 48_000.0,
            env_db: -120.0,
        }
    }
}

impl Effect for Compressor {
    meta!("core.compressor", "Compressor");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let p = &self.params;
        let (th, ratio, att, rel, makeup) = (p.get(0), p.get(1), coef(p.get(2), self.sr), coef(p.get(3), self.sr), db(p.get(4)));
        for s in buf.iter_mut() {
            let lvl = to_db(s.abs());
            let k = if lvl > self.env_db { att } else { rel };
            self.env_db = lvl + k * (self.env_db - lvl);
            let over = self.env_db - th;
            let gain_db = if over > 0.0 { -over * (1.0 - 1.0 / ratio) } else { 0.0 };
            *s *= db(gain_db) * makeup;
        }
    }
}

pub struct Limiter {
    params: Arc<Params>,
    sr: f32,
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::new("ceiling", "Ceiling", -24.0, 0.0, -1.0, "dB").primary(), ParamSpec::new("release", "Release", 5.0, 500.0, 60.0, "ms").primary()]), sr: 48_000.0, gain: 1.0 }
    }
}

impl Effect for Limiter {
    meta!("core.limiter", "Limiter");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let ceil = db(self.params.get(0));
        let rel = coef(self.params.get(1), self.sr);
        for s in buf.iter_mut() {
            let want = if s.abs() * self.gain > ceil { ceil / s.abs().max(1e-9) } else { 1.0 };
            self.gain = if want < self.gain { want } else { want + rel * (self.gain - want) };
            *s = (*s * self.gain).clamp(-ceil, ceil);
        }
    }
}

// ---------------------------------------------------------------- EQ

pub struct Eq3 {
    params: Arc<Params>,
    sr: f32,
    f: [Bq; 3],
    last: [f32; 4],
}

impl Default for Eq3 {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("low", "Low", -15.0, 15.0, 0.0, "dB").primary(),
                ParamSpec::new("mid", "Mid", -15.0, 15.0, 0.0, "dB").primary(),
                ParamSpec::new("high", "High", -15.0, 15.0, 0.0, "dB"),
                ParamSpec::new("mid_freq", "Mid frequency", 200.0, 5000.0, 1000.0, "Hz"),
            ]),
            sr: 48_000.0,
            f: [Bq::default(); 3],
            last: [f32::NAN; 4],
        }
    }
}

impl Effect for Eq3 {
    meta!("core.eq3", "3-Band EQ");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.last = [f32::NAN; 4];
    }
    fn process(&mut self, buf: &mut [f32]) {
        let v = [self.params.get(0), self.params.get(1), self.params.get(2), self.params.get(3)];
        if v != self.last {
            self.last = v;
            self.f[0].set(Bq::shelf(self.sr, 120.0, v[0], false));
            self.f[1].set(Bq::peak(self.sr, v[3], 0.9, v[1]));
            self.f[2].set(Bq::shelf(self.sr, 7000.0, v[2], true));
        }
        for s in buf.iter_mut() {
            let [a, b, c] = &mut self.f;
            *s = c.run(b.run(a.run(*s)));
        }
    }
}

// ---------------------------------------------------------------- modulation

pub struct Chorus {
    params: Arc<Params>,
    sr: f32,
    d: Delay,
    ph: f32,
}

impl Default for Chorus {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("rate", "Rate", 0.05, 5.0, 0.8, "Hz"),
                ParamSpec::new("depth", "Depth", 0.5, 15.0, 6.0, "ms").primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.5, "").primary(),
            ]),
            sr: 48_000.0,
            d: Delay::new(4),
            ph: 0.0,
        }
    }
}

impl Effect for Chorus {
    meta!("core.chorus", "Chorus");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.d = Delay::new((sr * 0.05) as usize);
    }
    fn process(&mut self, buf: &mut [f32]) {
        let (rate, depth, mix) = (self.params.get(0), self.params.get(1) * 0.001 * self.sr, self.params.get(2));
        let base = 0.012 * self.sr;
        for s in buf.iter_mut() {
            self.d.push(*s);
            let a = self.d.read(base + depth * (0.5 + 0.5 * (self.ph * TAU).sin()));
            let b = self.d.read(base * 1.3 + depth * (0.5 + 0.5 * ((self.ph + 0.33) * TAU).sin()));
            *s = *s * (1.0 - mix * 0.5) + (a + b) * 0.5 * mix;
            self.ph = (self.ph + rate / self.sr) % 1.0;
        }
    }
}

pub struct Flanger {
    params: Arc<Params>,
    sr: f32,
    d: Delay,
    ph: f32,
    fb: f32,
}

impl Default for Flanger {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("rate", "Rate", 0.05, 5.0, 0.3, "Hz"),
                ParamSpec::new("depth", "Depth", 0.1, 8.0, 3.0, "ms").primary(),
                ParamSpec::new("feedback", "Feedback", 0.0, 0.95, 0.6, "").primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.5, ""),
            ]),
            sr: 48_000.0,
            d: Delay::new(4),
            ph: 0.0,
            fb: 0.0,
        }
    }
}

impl Effect for Flanger {
    meta!("core.flanger", "Flanger");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.d = Delay::new((sr * 0.02) as usize);
    }
    fn process(&mut self, buf: &mut [f32]) {
        let (rate, depth, fbk, mix) = (self.params.get(0), self.params.get(1) * 0.001 * self.sr, self.params.get(2), self.params.get(3));
        for s in buf.iter_mut() {
            self.d.push(*s + self.fb * fbk);
            let w = self.d.read(1.0 + depth * (0.5 + 0.5 * (self.ph * TAU).sin()));
            self.fb = w;
            *s = *s * (1.0 - mix) + w * mix;
            self.ph = (self.ph + rate / self.sr) % 1.0;
        }
    }
}

pub struct Phaser {
    params: Arc<Params>,
    sr: f32,
    z: [f32; 8],
    ph: f32,
    fb: f32,
}

impl Default for Phaser {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("rate", "Rate", 0.05, 5.0, 0.4, "Hz").primary(),
                ParamSpec::new("depth", "Depth", 0.0, 1.0, 0.8, ""),
                ParamSpec::new("feedback", "Feedback", 0.0, 0.9, 0.5, "").primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.5, ""),
            ]),
            sr: 48_000.0,
            z: [0.0; 8],
            ph: 0.0,
            fb: 0.0,
        }
    }
}

impl Effect for Phaser {
    meta!("core.phaser", "Phaser");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let (rate, depth, fbk, mix) = (self.params.get(0), self.params.get(1), self.params.get(2), self.params.get(3));
        for s in buf.iter_mut() {
            let lfo = 0.5 + 0.5 * (self.ph * TAU).sin();
            let fc = 200.0 * (1.0 + depth * lfo * 15.0);
            let t = (PI * fc / self.sr).tan();
            let a = (t - 1.0) / (t + 1.0);
            let mut x = *s + self.fb * fbk;
            for z in &mut self.z {
                let y = a * x + *z;
                *z = x - a * y;
                x = y;
            }
            self.fb = x;
            *s = *s * (1.0 - mix * 0.5) + x * mix * 0.5;
            self.ph = (self.ph + rate / self.sr) % 1.0;
        }
    }
}

pub struct Tremolo {
    params: Arc<Params>,
    sr: f32,
    ph: f32,
}

impl Default for Tremolo {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::new("rate", "Rate", 0.5, 20.0, 6.0, "Hz").primary(), ParamSpec::new("depth", "Depth", 0.0, 1.0, 0.6, "").primary()]), sr: 48_000.0, ph: 0.0 }
    }
}

impl Effect for Tremolo {
    meta!("core.tremolo", "Tremolo");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let (rate, depth) = (self.params.get(0), self.params.get(1));
        for s in buf.iter_mut() {
            *s *= 1.0 - depth * (0.5 + 0.5 * (self.ph * TAU).sin());
            self.ph = (self.ph + rate / self.sr) % 1.0;
        }
    }
}

// ---------------------------------------------------------------- voice / character

/// Two extra pitch-shifted voices under your own.
pub struct Harmonizer {
    params: Arc<Params>,
    a: PitchShift,
    b: PitchShift,
    ta: Vec<f32>,
    tb: Vec<f32>,
}

impl Default for Harmonizer {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("voice1", "Voice 1", -12.0, 12.0, 4.0, "st").primary(),
                ParamSpec::new("voice2", "Voice 2", -12.0, 12.0, 7.0, "st"),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.5, "").primary(),
            ]),
            a: PitchShift::new(),
            b: PitchShift::new(),
            ta: Vec::new(),
            tb: Vec::new(),
        }
    }
}

impl Effect for Harmonizer {
    meta!("core.harmonizer", "Harmonizer");
    fn prepare(&mut self, sr: f32, max_block: usize) {
        for p in [&mut self.a, &mut self.b] {
            p.prepare(sr, max_block);
            p.params().set(1, 1.0); // fully wet; we mix ourselves
        }
        self.ta = vec![0.0; max_block];
        self.tb = vec![0.0; max_block];
    }
    fn process(&mut self, buf: &mut [f32]) {
        let n = buf.len().min(self.ta.len());
        self.a.params().set(0, self.params.get(0));
        self.b.params().set(0, self.params.get(1));
        let mix = self.params.get(2);
        self.ta[..n].copy_from_slice(&buf[..n]);
        self.tb[..n].copy_from_slice(&buf[..n]);
        self.a.process(&mut self.ta[..n]);
        self.b.process(&mut self.tb[..n]);
        for ((s, a), b) in buf[..n].iter_mut().zip(&self.ta[..n]).zip(&self.tb[..n]) {
            *s = *s * (1.0 - mix * 0.4) + (a + b) * 0.5 * mix;
        }
    }
    fn latency_samples(&self) -> usize {
        self.a.latency_samples()
    }
}

/// Turns any voice into a whisper: band envelopes shape noise.
pub struct Whisper {
    params: Arc<Params>,
    m: [Bq; 12],
    c: [Bq; 12],
    env: [f32; 12],
    rng: u32,
    sr: f32,
}

impl Default for Whisper {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::new("amount", "Amount", 0.0, 1.0, 1.0, "").primary()]), m: [Bq::default(); 12], c: [Bq::default(); 12], env: [0.0; 12], rng: 0x1234_5678, sr: 48_000.0 }
    }
}

impl Effect for Whisper {
    meta!("core.whisper", "Whisper");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        for i in 0..12 {
            let f = 200.0 * 2f32.powf(i as f32 * 0.5);
            self.m[i].set(Bq::bandpass(sr, f, 2.5));
            self.c[i].set(Bq::bandpass(sr, f, 2.5));
        }
    }
    fn process(&mut self, buf: &mut [f32]) {
        let amt = self.params.get(0);
        let att = coef(3.0, self.sr);
        let rel = coef(40.0, self.sr);
        for s in buf.iter_mut() {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            let noise = (self.rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let mut out = 0.0;
            for i in 0..12 {
                let v = self.m[i].run(*s).abs();
                let k = if v > self.env[i] { att } else { rel };
                self.env[i] = v + k * (self.env[i] - v);
                out += self.c[i].run(noise) * self.env[i];
            }
            *s = *s * (1.0 - amt) + out * 6.0 * amt;
        }
    }
}

/// While "Hold" is on, loops the last slice of audio (beat-repeat).
pub struct Stutter {
    params: Arc<Params>,
    sr: f32,
    hist: Delay,
    held: bool,
    slice: Vec<f32>,
    len: usize,
    pos: usize,
}

const SLICES: [f32; 4] = [0.0625, 0.125, 0.25, 0.5];

impl Default for Stutter {
    fn default() -> Self {
        Self {
            params: Params::new(vec![ParamSpec::toggle("hold", "Hold", false).primary(), ParamSpec::choice("length", "Length", &["1/16 s", "1/8 s", "1/4 s", "1/2 s"], 1).primary()]),
            sr: 48_000.0,
            hist: Delay::new(4),
            held: false,
            slice: Vec::new(),
            len: 0,
            pos: 0,
        }
    }
}

impl Effect for Stutter {
    meta!("core.stutter", "Stutter");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.hist = Delay::new((sr * 0.6) as usize);
        self.slice = vec![0.0; (sr * 0.6) as usize];
    }
    fn process(&mut self, buf: &mut [f32]) {
        let hold = self.params.get_bool(0);
        if hold && !self.held {
            self.len = ((SLICES[self.params.get_index(1).min(3)] * self.sr) as usize).min(self.slice.len() - 1).max(64);
            for i in 0..self.len {
                self.slice[i] = self.hist.read((self.len - i) as f32);
            }
            let f = 64.min(self.len / 4);
            for i in 0..f {
                let g = i as f32 / f as f32;
                self.slice[i] *= g;
                self.slice[self.len - 1 - i] *= g;
            }
            self.pos = 0;
        }
        self.held = hold;
        for s in buf.iter_mut() {
            self.hist.push(*s);
            if hold {
                *s = self.slice[self.pos];
                self.pos = (self.pos + 1) % self.len;
            }
        }
    }
}

/// While "Hold" is on, sustains the current sound forever (granular freeze).
pub struct Freeze {
    params: Arc<Params>,
    sr: f32,
    hist: Delay,
    held: bool,
    grain: Vec<f32>,
    ph: [f32; 2],
    mix: f32,
}

impl Default for Freeze {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::toggle("hold", "Hold", false).primary(), ParamSpec::new("level", "Level", 0.0, 1.5, 1.0, "").primary()]), sr: 48_000.0, hist: Delay::new(4), held: false, grain: Vec::new(), ph: [0.0, 0.5], mix: 0.0 }
    }
}

impl Effect for Freeze {
    meta!("core.freeze", "Freeze");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.hist = Delay::new((sr * 0.2) as usize);
        self.grain = vec![0.0; (sr * 0.12) as usize];
    }
    fn process(&mut self, buf: &mut [f32]) {
        let hold = self.params.get_bool(0);
        let level = self.params.get(1);
        if hold && !self.held {
            let n = self.grain.len();
            for i in 0..n {
                self.grain[i] = self.hist.read((n - i) as f32);
            }
        }
        self.held = hold;
        let n = self.grain.len() as f32;
        let step = 1.0 / n;
        for s in buf.iter_mut() {
            self.hist.push(*s);
            self.mix += ((hold as u8 as f32) - self.mix) * 0.002;
            if self.mix > 1e-3 {
                let mut g = 0.0;
                for p in &mut self.ph {
                    let i = (*p * n) as usize;
                    let w = (PI * *p).sin();
                    g += self.grain[i.min(self.grain.len() - 1)] * w * w;
                    *p = (*p + step) % 1.0;
                }
                *s = *s * (1.0 - self.mix) + g * level * self.mix;
            }
        }
    }
}

/// Auto-wah: a resonant filter that opens as you get louder.
pub struct EnvFilter {
    params: Arc<Params>,
    sr: f32,
    env: f32,
    f: Bq,
    n: usize,
}

impl Default for EnvFilter {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("sensitivity", "Sensitivity", 0.0, 1.0, 0.6, "").primary(),
                ParamSpec::new("base", "Base", 100.0, 1500.0, 300.0, "Hz"),
                ParamSpec::new("range", "Range", 0.5, 5.0, 3.0, "oct").primary(),
                ParamSpec::new("q", "Resonance", 0.5, 12.0, 4.0, ""),
            ]),
            sr: 48_000.0,
            env: 0.0,
            f: Bq::default(),
            n: 0,
        }
    }
}

impl Effect for EnvFilter {
    meta!("core.autowah", "Auto-Wah");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let (sens, base, range, q) = (self.params.get(0), self.params.get(1), self.params.get(2), self.params.get(3));
        let att = coef(5.0, self.sr);
        let rel = coef(80.0, self.sr);
        for s in buf.iter_mut() {
            let v = s.abs();
            self.env = v + if v > self.env { att } else { rel } * (self.env - v);
            if self.n % 16 == 0 {
                let open = (self.env * 8.0 * sens).min(1.0);
                self.f.set(Bq::bandpass(self.sr, base * 2f32.powf(open * range), q));
            }
            self.n = self.n.wrapping_add(1);
            *s = self.f.run(*s) * (1.0 + q * 0.2);
        }
    }
}

/// Volume-reactive distortion: the louder you are, the dirtier it gets.
pub struct ShoutDrive {
    params: Arc<Params>,
    sr: f32,
    env: f32,
}

impl Default for ShoutDrive {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::new("threshold", "Kicks in at", -40.0, 0.0, -18.0, "dB").primary(), ParamSpec::new("amount", "Max drive", 0.0, 1.0, 0.7, "").primary()]), sr: 48_000.0, env: 0.0 }
    }
}

impl Effect for ShoutDrive {
    meta!("core.shout", "Shout Drive");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let th = db(self.params.get(0));
        let amt = self.params.get(1);
        let att = coef(10.0, self.sr);
        let rel = coef(250.0, self.sr);
        for s in buf.iter_mut() {
            let v = s.abs();
            self.env = v + if v > self.env { att } else { rel } * (self.env - v);
            let over = ((self.env / th).max(1.0).log2() / 3.0).min(1.0) * amt;
            let k = 1.0 + over * 30.0;
            let d = (*s * k).tanh() / k.tanh().max(1e-3);
            *s = *s * (1.0 - over) + d * over;
        }
    }
}

/// RNNoise noise suppression (keyboard, fans, background chatter).
pub struct Denoise {
    params: Arc<Params>,
    state: Option<Box<nnnoiseless::DenoiseState<'static>>>,
    inbuf: Vec<f32>,
    outbuf: Vec<f32>,
    frame_in: [f32; nnnoiseless::FRAME_SIZE],
    frame_out: [f32; nnnoiseless::FRAME_SIZE],
    fill: usize,
    active: bool,
}

impl Default for Denoise {
    fn default() -> Self {
        Self {
            params: Params::new(vec![ParamSpec::new("amount", "Amount", 0.0, 1.0, 1.0, "").primary()]),
            state: None,
            inbuf: Vec::new(),
            outbuf: Vec::new(),
            frame_in: [0.0; nnnoiseless::FRAME_SIZE],
            frame_out: [0.0; nnnoiseless::FRAME_SIZE],
            fill: 0,
            active: false,
        }
    }
}

impl Effect for Denoise {
    meta!("core.denoise", "Noise Suppression");
    fn prepare(&mut self, sr: f32, _: usize) {
        // RNNoise is trained for 48 kHz; at other rates it is bypassed.
        self.active = (sr - 48_000.0).abs() < 1.0;
        if self.active && self.state.is_none() {
            self.state = Some(nnnoiseless::DenoiseState::new());
        }
        self.inbuf = vec![0.0; nnnoiseless::FRAME_SIZE];
        self.outbuf = vec![0.0; nnnoiseless::FRAME_SIZE];
        self.fill = 0;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let Some(st) = self.state.as_mut().filter(|_| self.active) else { return };
        let amt = self.params.get(0);
        let n = nnnoiseless::FRAME_SIZE;
        for s in buf.iter_mut() {
            let dry = self.inbuf[self.fill];
            self.inbuf[self.fill] = *s;
            let wet = self.outbuf[self.fill];
            self.fill += 1;
            if self.fill == n {
                for i in 0..n {
                    self.frame_in[i] = self.inbuf[i] * 32768.0;
                }
                st.process_frame(&mut self.frame_out, &self.frame_in);
                for i in 0..n {
                    self.outbuf[i] = self.frame_out[i] / 32768.0;
                }
                self.fill = 0;
            }
            // One frame of latency: output the processed previous frame.
            *s = wet * amt + dry * (1.0 - amt);
        }
    }
    fn latency_samples(&self) -> usize {
        if self.active {
            nnnoiseless::FRAME_SIZE
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 300.0 * TAU / 48_000.0).sin()).collect()
    }

    fn run(fx: &mut dyn Effect, x: &mut [f32]) {
        fx.prepare(48_000.0, 4096);
        for c in x.chunks_mut(480) {
            fx.process(c);
        }
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    #[test]
    fn every_effect_is_finite_and_audible() {
        let effects: Vec<Box<dyn Effect>> = vec![
            Box::new(Compressor::default()),
            Box::new(Limiter::default()),
            Box::new(Eq3::default()),
            Box::new(Chorus::default()),
            Box::new(Flanger::default()),
            Box::new(Phaser::default()),
            Box::new(Tremolo::default()),
            Box::new(Harmonizer::default()),
            Box::new(Whisper::default()),
            Box::new(Stutter::default()),
            Box::new(Freeze::default()),
            Box::new(EnvFilter::default()),
            Box::new(ShoutDrive::default()),
            Box::new(Denoise::default()),
        ];
        for mut fx in effects {
            let mut x = tone(48_000, 0.4);
            run(fx.as_mut(), &mut x);
            assert!(x.iter().all(|s| s.is_finite()), "{} produced NaN", fx.id());
            assert!(peak(&x[24_000..]) > 0.005, "{} went silent", fx.id());
        }
    }

    #[test]
    fn compressor_and_limiter_tame_peaks() {
        let mut c = Compressor::default();
        c.params().set(4, 0.0); // no makeup
        let mut x = tone(48_000, 0.9);
        run(&mut c, &mut x);
        assert!(peak(&x[24_000..]) < 0.5);
        let mut l = Limiter::default();
        let mut x = tone(48_000, 1.5);
        run(&mut l, &mut x);
        assert!(peak(&x) <= db(-1.0) + 1e-4);
    }

    #[test]
    fn stutter_repeats_while_held() {
        let mut s = Stutter::default();
        s.prepare(48_000.0, 4096);
        let ramp: Vec<f32> = (0..48_000).map(|i| (i as f32 / 48_000.0) * 0.5).collect();
        let mut a = ramp[..24_000].to_vec();
        s.process(&mut a);
        s.params().set(0, 1.0);
        let mut b = ramp[24_000..].to_vec();
        s.process(&mut b);
        // The output repeats with the slice length (1/8 s = 6000 samples).
        assert!((b[1000] - b[7000]).abs() < 1e-6);
    }
}
