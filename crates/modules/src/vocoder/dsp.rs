//! Vocoder DSP: filter bank, synth carrier, pitch detection and correction.
//! Everything here is allocation-free once built.

use std::f32::consts::{PI, TAU};

pub const MAX_BANDS: usize = 64;

/// RBJ band-pass (constant 0 dB peak).
#[derive(Clone, Copy, Default)]
struct Bp {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Bp {
    fn set(&mut self, sr: f32, fc: f32, q: f32) {
        let w = TAU * fc / sr;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b2 = -alpha / a0;
        self.a1 = -2.0 * w.cos() / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }
}

/// One-pole high-pass used for the sibilance path.
#[derive(Clone, Copy, Default)]
struct Hp {
    a: f32,
    x1: f32,
    y1: f32,
}

impl Hp {
    fn set(&mut self, sr: f32, fc: f32) {
        self.a = (-TAU * fc / sr).exp();
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.a * (self.y1 + x - self.x1);
        self.x1 = x;
        self.y1 = y;
        y
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BankSettings {
    pub bands: usize,
    pub lo: f32,
    pub hi: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// Shifts which voice band drives which carrier band (in bands).
    pub formant: f32,
    /// Level of the voice's own hiss (consonants) added on top.
    pub sibilance: f32,
    /// Flatten the carrier's spectrum so busy music still carries words.
    pub whiten: bool,
}

impl Default for BankSettings {
    fn default() -> Self {
        Self { bands: 24, lo: 80.0, hi: 8000.0, attack_ms: 4.0, release_ms: 60.0, formant: 0.0, sibilance: 0.3, whiten: true }
    }
}

/// A channel vocoder: the voice's band envelopes shape the carrier's bands.
pub struct Bank {
    sr: f32,
    s: BankSettings,
    m: [[Bp; 2]; MAX_BANDS],
    c: [[Bp; 2]; MAX_BANDS],
    env_m: [f32; MAX_BANDS],
    env_c: [f32; MAX_BANDS],
    att: f32,
    rel: f32,
    car_coef: f32,
    hp: Hp,
    gain: f32,
    /// Smoothed overall voice level (for the talk gate).
    pub voice_level: f32,
}

impl Bank {
    pub fn new(sr: f32, s: BankSettings) -> Self {
        let mut b = Self {
            sr,
            s,
            m: [[Bp::default(); 2]; MAX_BANDS],
            c: [[Bp::default(); 2]; MAX_BANDS],
            env_m: [0.0; MAX_BANDS],
            env_c: [0.0; MAX_BANDS],
            att: 0.0,
            rel: 0.0,
            car_coef: 0.0,
            hp: Hp::default(),
            gain: 1.0,
            voice_level: 0.0,
        };
        b.configure(s);
        b
    }

    pub fn settings(&self) -> BankSettings {
        self.s
    }

    /// Recomputes filters. Cheap and allocation-free, so it can run on the audio thread.
    pub fn configure(&mut self, s: BankSettings) {
        let n = s.bands.clamp(4, MAX_BANDS);
        let structural = n != self.s.bands || s.lo != self.s.lo || s.hi != self.s.hi;
        self.s = BankSettings { bands: n, ..s };
        let lo = s.lo.clamp(40.0, 1000.0);
        let hi = s.hi.clamp(lo * 4.0, self.sr * 0.45);
        let octaves = (hi / lo).log2();
        let bpo = n as f32 / octaves;
        let q = 1.0 / (2f32.powf(0.5 / bpo) - 2f32.powf(-0.5 / bpo));
        for i in 0..n {
            let fc = lo * 2f32.powf((i as f32 + 0.5) / bpo);
            for k in 0..2 {
                self.m[i][k].set(self.sr, fc, q);
                self.c[i][k].set(self.sr, fc, q);
                if structural {
                    self.m[i][k].reset();
                    self.c[i][k].reset();
                }
            }
        }
        if structural {
            self.env_m = [0.0; MAX_BANDS];
            self.env_c = [0.0; MAX_BANDS];
        }
        self.att = (-1.0 / (s.attack_ms.max(0.5) * 0.001 * self.sr)).exp();
        self.rel = (-1.0 / (s.release_ms.max(1.0) * 0.001 * self.sr)).exp();
        self.car_coef = (-1.0 / (0.02 * self.sr)).exp();
        self.hp.set(self.sr, 5000.0);
        // Narrow cascaded bands lose level; make up for it roughly.
        self.gain = (n as f32).sqrt() * 2.2;
    }

    /// Band envelopes of the voice (for meters).
    pub fn envelopes(&self) -> &[f32] {
        &self.env_m[..self.s.bands]
    }

    /// Vocodes one sample.
    #[inline]
    pub fn run(&mut self, voice: f32, carrier: f32) -> f32 {
        let n = self.s.bands;
        for i in 0..n {
            let [a, b] = &mut self.m[i];
            let v = b.run(a.run(voice)).abs();
            let e = &mut self.env_m[i];
            let k = if v > *e { self.att } else { self.rel };
            *e = v + k * (*e - v);
        }
        let shift = self.s.formant;
        let mut out = 0.0;
        for i in 0..n {
            let [a, b] = &mut self.c[i];
            let cb = b.run(a.run(carrier));
            let mut amp = cb;
            if self.s.whiten {
                let ec = &mut self.env_c[i];
                *ec = cb.abs() + self.car_coef * (*ec - cb.abs());
                amp = cb / (*ec + 0.003);
            }
            // Formant shift: read the voice envelope from a neighbouring band.
            let src = i as f32 - shift;
            let env = if shift == 0.0 {
                self.env_m[i]
            } else if src <= 0.0 {
                self.env_m[0]
            } else if src >= (n - 1) as f32 {
                self.env_m[n - 1]
            } else {
                let j = src as usize;
                let f = src - j as f32;
                self.env_m[j] * (1.0 - f) + self.env_m[j + 1] * f
            };
            out += amp * env;
        }
        let level = voice.abs();
        self.voice_level = if level > self.voice_level { level } else { self.voice_level * 0.9995 };
        let whiten_scale = if self.s.whiten { 0.08 } else { 1.0 };
        out * self.gain * whiten_scale + self.hp.run(voice) * self.s.sibilance
    }
}

/// Note number to frequency.
pub fn note_hz(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

pub fn hz_note(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// Band-limited saw + sub-octave square, up to 8 voices.
pub struct Synth {
    sr: f32,
    voices: [SynthVoice; 8],
}

#[derive(Clone, Copy, Default)]
struct SynthVoice {
    note: u8,
    on: bool,
    phase: f32,
    sub: f32,
    env: f32,
    vel: f32,
}

#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

impl Synth {
    pub fn new(sr: f32) -> Self {
        Self { sr, voices: [SynthVoice::default(); 8] }
    }

    /// Sets which notes are held. Notes not listed are released.
    pub fn set_notes(&mut self, notes: &[(u8, u8)]) {
        for v in &mut self.voices {
            if v.on && !notes.iter().any(|(n, _)| *n == v.note) {
                v.on = false;
            }
        }
        for &(n, vel) in notes {
            if self.voices.iter().any(|v| v.on && v.note == n) {
                continue;
            }
            // Reuse the quietest voice.
            let slot = self.voices.iter_mut().min_by(|a, b| (a.on as u8, a.env).partial_cmp(&(b.on as u8, b.env)).unwrap()).unwrap();
            *slot = SynthVoice { note: n, on: true, phase: slot.phase, sub: slot.sub, env: slot.env, vel: vel as f32 / 127.0 };
        }
    }

    pub fn active(&self) -> bool {
        self.voices.iter().any(|v| v.on || v.env > 1e-4)
    }

    #[inline]
    pub fn sample(&mut self) -> f32 {
        let att = 1.0 - (-1.0 / (0.004 * self.sr)).exp();
        let rel = 1.0 - (-1.0 / (0.05 * self.sr)).exp();
        let mut out = 0.0;
        for v in &mut self.voices {
            let target = if v.on { 1.0 } else { 0.0 };
            v.env += (target - v.env) * if v.on { att } else { rel };
            if v.env < 1e-4 && !v.on {
                continue;
            }
            let dt = note_hz(v.note as f32) / self.sr;
            let saw = 2.0 * v.phase - 1.0 - poly_blep(v.phase, dt);
            let sdt = dt * 0.5;
            let mut sq = if v.sub < 0.5 { 1.0 } else { -1.0 };
            sq += poly_blep(v.sub, sdt);
            sq -= poly_blep((v.sub + 0.5) % 1.0, sdt);
            out += (saw * 0.7 + sq * 0.35) * v.env * (0.5 + 0.5 * v.vel);
            v.phase = (v.phase + dt) % 1.0;
            v.sub = (v.sub + sdt) % 1.0;
        }
        out * 0.4
    }
}

/// A softer synth for MIDI backing tracks (triangle-ish), up to 16 voices.
pub struct Backing {
    sr: f32,
    voices: [(u8, bool, f32, f32, f32); 16], // note, on, phase, env, vel
}

impl Backing {
    pub fn new(sr: f32) -> Self {
        Self { sr, voices: [(0, false, 0.0, 0.0, 0.0); 16] }
    }

    pub fn set_notes(&mut self, notes: &[(u8, u8)]) {
        for v in &mut self.voices {
            if v.1 && !notes.iter().any(|(n, _)| *n == v.0) {
                v.1 = false;
            }
        }
        for &(n, vel) in notes {
            if self.voices.iter().any(|v| v.1 && v.0 == n) {
                continue;
            }
            if let Some(slot) = self.voices.iter_mut().min_by(|a, b| (a.1 as u8, a.3).partial_cmp(&(b.1 as u8, b.3)).unwrap()) {
                *slot = (n, true, slot.2, slot.3, vel as f32 / 127.0);
            }
        }
    }

    #[inline]
    pub fn sample(&mut self) -> f32 {
        let att = 1.0 - (-1.0 / (0.005 * self.sr)).exp();
        let rel = 1.0 - (-1.0 / (0.12 * self.sr)).exp();
        let mut out = 0.0;
        for v in &mut self.voices {
            v.3 += ((v.1 as u8 as f32) - v.3) * if v.1 { att } else { rel };
            if v.3 < 1e-4 && !v.1 {
                continue;
            }
            let ph = v.2;
            let tri = 4.0 * (ph - (ph + 0.5).floor()).abs() - 1.0;
            let sine = (ph * TAU).sin();
            out += (tri * 0.4 + sine * 0.6) * v.3 * (0.3 + 0.7 * v.4);
            v.2 = (ph + note_hz(v.0 as f32) / self.sr) % 1.0;
        }
        out * 0.18
    }
}

/// YIN pitch detection on `buf` (already at `sr`). Returns (Hz, clarity 0–1).
pub fn yin(buf: &[f32], sr: f32, fmin: f32, fmax: f32, diff: &mut [f32]) -> Option<(f32, f32)> {
    let tau_min = (sr / fmax) as usize;
    let tau_max = ((sr / fmin) as usize).min(buf.len() / 2).min(diff.len() - 1);
    if tau_max <= tau_min + 2 {
        return None;
    }
    let w = buf.len() - tau_max;
    let energy: f32 = buf[..w].iter().map(|x| x * x).sum();
    if energy / (w as f32) < 1e-6 {
        return None;
    }
    diff[0] = 1.0;
    let mut running = 0.0;
    for tau in 1..=tau_max {
        let mut d = 0.0;
        for i in 0..w {
            let x = buf[i] - buf[i + tau];
            d += x * x;
        }
        running += d;
        diff[tau] = if running > 0.0 { d * tau as f32 / running } else { 1.0 };
    }
    let threshold = 0.15;
    let mut tau = tau_min;
    while tau < tau_max {
        if diff[tau] < threshold {
            while tau + 1 < tau_max && diff[tau + 1] < diff[tau] {
                tau += 1;
            }
            break;
        }
        tau += 1;
    }
    if tau >= tau_max {
        return None;
    }
    // Parabolic interpolation for sub-sample accuracy.
    let (a, b, c) = (diff[tau - 1], diff[tau], diff[tau + 1]);
    let den = a + c - 2.0 * b;
    let shift = if den.abs() > 1e-9 { 0.5 * (a - c) / den } else { 0.0 };
    let period = tau as f32 + shift;
    Some((sr / period, (1.0 - b).clamp(0.0, 1.0)))
}

/// Real-time pitch correction toward a target note (melody follow).
/// Detects the voice's pitch at a quarter of the sample rate and shifts it
/// with two crossfading delay taps.
pub struct Corrector {
    sr: f32,
    dec: usize,
    acc: f32,
    acc_n: usize,
    ring: Vec<f32>,
    ring_pos: usize,
    diff: Vec<f32>,
    hop: usize,
    since: usize,
    /// Current shift ratio, smoothed.
    ratio: f32,
    target_ratio: f32,
    pub detected_hz: f32,
    delay: Vec<f32>,
    wpos: usize,
    phase: f32,
    window: f32,
}

impl Corrector {
    pub fn new(sr: f32) -> Self {
        let dec = (sr / 12_000.0).round().max(1.0) as usize;
        let dsr = sr / dec as f32;
        let n = (dsr * 0.032) as usize; // 32 ms analysis window
        let window = sr * 0.03;
        Self {
            sr,
            dec,
            acc: 0.0,
            acc_n: 0,
            ring: vec![0.0; n],
            ring_pos: 0,
            diff: vec![0.0; n / 2 + 2],
            hop: (n / 4).max(1),
            since: 0,
            ratio: 1.0,
            target_ratio: 1.0,
            detected_hz: 0.0,
            delay: vec![0.0; (window as usize) * 4 + 8],
            wpos: 0,
            phase: 0.0,
            window,
        }
    }

    /// Processes one sample. `target` is the melody note (None = pass through),
    /// `strength` 0–1 how hard to pull toward it.
    #[inline]
    pub fn run(&mut self, x: f32, target: Option<f32>, strength: f32) -> f32 {
        // Decimate (box filter) into the analysis ring.
        self.acc += x;
        self.acc_n += 1;
        if self.acc_n == self.dec {
            let n = self.ring.len();
            self.ring[self.ring_pos] = self.acc / self.dec as f32;
            self.ring_pos = (self.ring_pos + 1) % n;
            self.acc = 0.0;
            self.acc_n = 0;
            self.since += 1;
            if self.since >= self.hop {
                self.since = 0;
                self.analyse(target, strength);
            }
        }
        self.ratio += (self.target_ratio - self.ratio) * 0.002;
        self.shift(x)
    }

    fn analyse(&mut self, target: Option<f32>, strength: f32) {
        let n = self.ring.len();
        // Unroll the ring into the front of `delay`-free scratch: reuse diff? Use a stack copy.
        let mut buf = [0.0f32; 512];
        let len = n.min(512);
        for (i, b) in buf.iter_mut().enumerate().take(len) {
            *b = self.ring[(self.ring_pos + i) % n];
        }
        let dsr = self.sr / self.dec as f32;
        match (yin(&buf[..len], dsr, 70.0, 900.0, &mut self.diff), target) {
            (Some((hz, clarity)), Some(note)) if clarity > 0.6 => {
                self.detected_hz = hz;
                // Move the target into the singer's octave.
                let sung = hz_note(hz);
                let mut t = note;
                while t - sung > 6.0 {
                    t -= 12.0;
                }
                while sung - t > 6.0 {
                    t += 12.0;
                }
                let full = 2f32.powf((t - sung) / 12.0);
                self.target_ratio = full.powf(strength.clamp(0.0, 1.0));
            }
            (Some((hz, _)), _) => {
                self.detected_hz = hz;
                self.target_ratio = 1.0;
            }
            _ => {
                self.detected_hz = 0.0;
            }
        }
    }

    #[inline]
    fn shift(&mut self, x: f32) -> f32 {
        let len = self.delay.len();
        self.delay[self.wpos] = x;
        let w = self.window;
        // The read heads drift at (1 - ratio) samples per sample.
        self.phase += (1.0 - self.ratio) / w;
        self.phase -= self.phase.floor();
        let mut out = 0.0;
        for k in 0..2 {
            let p = (self.phase + k as f32 * 0.5) % 1.0;
            let d = 2.0 + p * w;
            let r = self.wpos as f32 - d;
            let r = if r < 0.0 { r + len as f32 } else { r };
            let i = r as usize;
            let f = r - i as f32;
            let a = self.delay[i % len];
            let b = self.delay[(i + 1) % len];
            let g = (PI * p).sin();
            out += (a + (b - a) * f) * g * g;
        }
        self.wpos = (self.wpos + 1) % len;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(sr: f32, hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * hz * TAU / sr).sin() * 0.5).collect()
    }

    #[test]
    fn yin_finds_pitch() {
        let sr = 12_000.0;
        let x = tone(sr, 220.0, 400);
        let mut diff = vec![0.0; 300];
        let (hz, clarity) = yin(&x, sr, 70.0, 900.0, &mut diff).unwrap();
        assert!((hz - 220.0).abs() < 2.0, "{hz}");
        assert!(clarity > 0.9);
        assert!(yin(&vec![0.0; 400], sr, 70.0, 900.0, &mut diff).is_none());
    }

    #[test]
    fn vocoder_is_silent_without_voice_and_loud_with_it() {
        let sr = 48_000.0;
        let mut bank = Bank::new(sr, BankSettings { sibilance: 0.0, ..Default::default() });
        let mut synth = Synth::new(sr);
        synth.set_notes(&[(57, 100)]);
        let mut quiet = 0.0f32;
        for _ in 0..4800 {
            let c = synth.sample();
            quiet = quiet.max(bank.run(0.0, c).abs());
        }
        assert!(quiet < 1e-3, "{quiet}");
        let voice = tone(sr, 180.0, 9600);
        let mut loud = 0.0f32;
        for v in voice {
            let c = synth.sample();
            loud = loud.max(bank.run(v, c).abs());
        }
        assert!(loud > 0.05, "{loud}");
    }

    #[test]
    fn corrector_pulls_toward_target() {
        let sr = 48_000.0;
        let mut c = Corrector::new(sr);
        let x = tone(sr, 200.0, 48_000);
        let mut out = Vec::new();
        for s in &x {
            out.push(c.run(*s, Some(hz_note(250.0)), 1.0));
        }
        // Measure the second half with YIN at full rate.
        let tail: Vec<f32> = out[30_000..30_000 + 4096].to_vec();
        let mut diff = vec![0.0; 2100];
        let (hz, _) = yin(&tail, sr, 70.0, 900.0, &mut diff).unwrap();
        assert!((hz - 250.0).abs() < 15.0, "corrected to {hz}");
    }

    #[test]
    fn synth_releases_notes() {
        let mut s = Synth::new(48_000.0);
        s.set_notes(&[(60, 100)]);
        for _ in 0..1000 {
            s.sample();
        }
        s.set_notes(&[]);
        for _ in 0..48_000 {
            s.sample();
        }
        assert!(!s.active());
    }
}
