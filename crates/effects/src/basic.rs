//! Small classic effects: gain, gate, filters, drive, echo, robot, crusher, reverb.

use std::f32::consts::PI;
use std::sync::Arc;

use ditto_engine::{Effect, ParamSpec, Params};

/// Implements the boilerplate parts of [`Effect`].
macro_rules! effect_meta {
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

// ---------------------------------------------------------------- Biquad

/// RBJ cookbook biquad, transposed direct form II.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum BiquadKind {
    LowPass,
    HighPass,
    BandPass,
}

impl Biquad {
    pub fn set(&mut self, kind: BiquadKind, sr: f32, freq: f32, q: f32) {
        let f = freq.clamp(10.0, sr * 0.45);
        let w = 2.0 * PI * f / sr;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q.max(0.05));
        let (b0, b1, b2) = match kind {
            BiquadKind::LowPass => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0),
            BiquadKind::HighPass => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0),
            BiquadKind::BandPass => (alpha, 0.0, -alpha),
        };
        let a0 = 1.0 + alpha;
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

// ---------------------------------------------------------------- Gain

pub struct Gain {
    params: Arc<Params>,
}

impl Default for Gain {
    fn default() -> Self {
        Self { params: Params::new(vec![ParamSpec::new("gain", "Gain", -24.0, 24.0, 0.0, "dB").primary()]) }
    }
}

impl Effect for Gain {
    effect_meta!("core.gain", "Gain");
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, buf: &mut [f32]) {
        let g = db(self.params.get(0));
        buf.iter_mut().for_each(|s| *s *= g);
    }
}

// ---------------------------------------------------------------- Noise gate

pub struct NoiseGate {
    params: Arc<Params>,
    sr: f32,
    env: f32,
    gain: f32,
    hold_left: f32,
}

impl Default for NoiseGate {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("threshold", "Threshold", -80.0, 0.0, -48.0, "dB").primary(),
                ParamSpec::new("attack", "Attack", 0.1, 50.0, 2.0, "ms"),
                ParamSpec::new("hold", "Hold", 0.0, 500.0, 40.0, "ms"),
                ParamSpec::new("release", "Release", 5.0, 1000.0, 120.0, "ms").primary(),
            ]),
            sr: 48_000.0,
            env: 0.0,
            gain: 0.0,
            hold_left: 0.0,
        }
    }
}

impl Effect for NoiseGate {
    effect_meta!("core.gate", "Noise Gate");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.reset();
    }
    fn process(&mut self, buf: &mut [f32]) {
        let p = &self.params;
        let thr = db(p.get(0));
        let coef = |ms: f32| (-1.0 / (ms.max(0.01) * 0.001 * self.sr)).exp();
        let (att, rel) = (coef(p.get(1)), coef(p.get(3)));
        let env_rel = coef(20.0);
        let hold = p.get(2) * 0.001 * self.sr;
        for s in buf.iter_mut() {
            let a = s.abs();
            self.env = if a > self.env { a } else { self.env * env_rel + a * (1.0 - env_rel) };
            let target = if self.env > thr {
                self.hold_left = hold;
                1.0
            } else if self.hold_left > 0.0 {
                self.hold_left -= 1.0;
                1.0
            } else {
                0.0
            };
            let c = if target > self.gain { att } else { rel };
            self.gain = target + (self.gain - target) * c;
            *s *= self.gain;
        }
    }
    fn reset(&mut self) {
        self.env = 0.0;
        self.gain = 0.0;
        self.hold_left = 0.0;
    }
}

// ---------------------------------------------------------------- Filter

pub struct Filter {
    params: Arc<Params>,
    sr: f32,
    bq: Biquad,
    last: (usize, f32, f32),
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::choice("mode", "Mode", &["Low pass", "High pass", "Band pass"], 0),
                ParamSpec::new("freq", "Frequency", 20.0, 20_000.0, 2_000.0, "Hz").primary(),
                ParamSpec::new("q", "Resonance", 0.3, 12.0, 0.707, "").primary(),
            ]),
            sr: 48_000.0,
            bq: Biquad::default(),
            last: (usize::MAX, 0.0, 0.0),
        }
    }
}

impl Effect for Filter {
    effect_meta!("core.filter", "Filter");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.last.0 = usize::MAX;
        self.bq.reset();
    }
    fn process(&mut self, buf: &mut [f32]) {
        let cur = (self.params.get_index(0), self.params.get(1), self.params.get(2));
        if cur != self.last {
            let kind = [BiquadKind::LowPass, BiquadKind::HighPass, BiquadKind::BandPass][cur.0.min(2)];
            self.bq.set(kind, self.sr, cur.1, cur.2);
            self.last = cur;
        }
        buf.iter_mut().for_each(|s| *s = self.bq.run(*s));
    }
    fn reset(&mut self) {
        self.bq.reset();
    }
}

// ---------------------------------------------------------------- Radio EQ

pub struct RadioEq {
    params: Arc<Params>,
    sr: f32,
    lo: [Biquad; 2],
    hi: [Biquad; 2],
    last: (f32, f32, f32),
}

impl Default for RadioEq {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("low_cut", "Low cut", 50.0, 2_000.0, 420.0, "Hz").primary(),
                ParamSpec::new("high_cut", "High cut", 800.0, 12_000.0, 3_200.0, "Hz").primary(),
                ParamSpec::new("resonance", "Resonance", 0.5, 4.0, 0.9, ""),
                ParamSpec::new("output", "Output", -12.0, 18.0, 4.0, "dB"),
            ]),
            sr: 48_000.0,
            lo: [Biquad::default(); 2],
            hi: [Biquad::default(); 2],
            last: (0.0, 0.0, 0.0),
        }
    }
}

impl Effect for RadioEq {
    effect_meta!("core.radio_eq", "Radio EQ");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.last = (0.0, 0.0, 0.0);
        self.reset();
    }
    fn process(&mut self, buf: &mut [f32]) {
        let cur = (self.params.get(0), self.params.get(1), self.params.get(2));
        if cur != self.last {
            for b in &mut self.lo {
                b.set(BiquadKind::HighPass, self.sr, cur.0, cur.2);
            }
            for b in &mut self.hi {
                b.set(BiquadKind::LowPass, self.sr, cur.1, cur.2);
            }
            self.last = cur;
        }
        let g = db(self.params.get(3));
        for s in buf.iter_mut() {
            let mut x = *s;
            for b in self.lo.iter_mut().chain(self.hi.iter_mut()) {
                x = b.run(x);
            }
            *s = x * g;
        }
    }
    fn reset(&mut self) {
        self.lo.iter_mut().chain(self.hi.iter_mut()).for_each(|b| b.reset());
    }
}

// ---------------------------------------------------------------- Drive

pub struct Drive {
    params: Arc<Params>,
    sr: f32,
    tone: Biquad,
    last_tone: f32,
}

impl Default for Drive {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("drive", "Drive", 0.0, 1.0, 0.5, "").primary(),
                ParamSpec::new("tone", "Tone", 500.0, 12_000.0, 4_000.0, "Hz"),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 1.0, "").primary(),
                ParamSpec::new("output", "Output", -24.0, 6.0, -4.0, "dB"),
            ]),
            sr: 48_000.0,
            tone: Biquad::default(),
            last_tone: 0.0,
        }
    }
}

impl Effect for Drive {
    effect_meta!("core.drive", "Drive");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.last_tone = 0.0;
        self.tone.reset();
    }
    fn process(&mut self, buf: &mut [f32]) {
        let t = self.params.get(1);
        if t != self.last_tone {
            self.tone.set(BiquadKind::LowPass, self.sr, t, 0.707);
            self.last_tone = t;
        }
        let pre = db(self.params.get(0) * 36.0);
        let mix = self.params.get(2);
        let out = db(self.params.get(3));
        for s in buf.iter_mut() {
            let wet = self.tone.run((*s * pre).tanh());
            *s = (*s + (wet - *s) * mix) * out;
        }
    }
    fn reset(&mut self) {
        self.tone.reset();
    }
}

// ---------------------------------------------------------------- Echo

pub struct Echo {
    params: Arc<Params>,
    sr: f32,
    buf: Vec<f32>,
    pos: usize,
}

impl Default for Echo {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("time", "Time", 10.0, 1_000.0, 180.0, "ms").primary(),
                ParamSpec::new("feedback", "Feedback", 0.0, 0.95, 0.35, "").primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.35, ""),
            ]),
            sr: 48_000.0,
            buf: vec![0.0; 1],
            pos: 0,
        }
    }
}

impl Effect for Echo {
    effect_meta!("core.echo", "Echo");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
        self.buf = vec![0.0; (sr * 1.05) as usize + 1];
        self.pos = 0;
    }
    fn process(&mut self, io: &mut [f32]) {
        let len = self.buf.len();
        let d = ((self.params.get(0) * 0.001 * self.sr) as usize).clamp(1, len - 1);
        let (fb, mix) = (self.params.get(1), self.params.get(2));
        for s in io.iter_mut() {
            let read = (self.pos + len - d) % len;
            let delayed = self.buf[read];
            self.buf[self.pos] = *s + delayed * fb;
            *s += delayed * mix;
            self.pos = (self.pos + 1) % len;
        }
    }
    fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
    }
}

// ---------------------------------------------------------------- Robot (ring modulator)

pub struct Robot {
    params: Arc<Params>,
    sr: f32,
    phase: f32,
}

impl Default for Robot {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("freq", "Frequency", 20.0, 1_500.0, 90.0, "Hz").primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 1.0, "").primary(),
            ]),
            sr: 48_000.0,
            phase: 0.0,
        }
    }
}

impl Effect for Robot {
    effect_meta!("core.robot", "Robot");
    fn prepare(&mut self, sr: f32, _: usize) {
        self.sr = sr;
    }
    fn process(&mut self, buf: &mut [f32]) {
        let inc = self.params.get(0) / self.sr;
        let mix = self.params.get(1);
        for s in buf.iter_mut() {
            let m = (2.0 * PI * self.phase).sin();
            *s += (*s * m - *s) * mix;
            self.phase = (self.phase + inc).fract();
        }
    }
}

// ---------------------------------------------------------------- Bitcrusher

pub struct Crusher {
    params: Arc<Params>,
    hold: f32,
    count: f32,
}

impl Default for Crusher {
    fn default() -> Self {
        Self {
            params: Params::new(vec![
                ParamSpec::new("bits", "Bits", 2.0, 16.0, 8.0, "").int().primary(),
                ParamSpec::new("downsample", "Downsample", 1.0, 32.0, 4.0, "×").int().primary(),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 1.0, ""),
            ]),
            hold: 0.0,
            count: 0.0,
        }
    }
}

impl Effect for Crusher {
    effect_meta!("core.crusher", "Crusher");
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, buf: &mut [f32]) {
        let levels = 2f32.powf(self.params.get(0) - 1.0);
        let ds = self.params.get(1).max(1.0);
        let mix = self.params.get(2);
        for s in buf.iter_mut() {
            if self.count <= 0.0 {
                self.hold = (*s * levels).round() / levels;
                self.count += ds;
            }
            self.count -= 1.0;
            *s += (self.hold - *s) * mix;
        }
    }
}

// ---------------------------------------------------------------- Reverb (Freeverb-style, mono)

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn run(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let y = self.buf[self.pos];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.pos] = x + self.store * fb;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.pos];
        let y = -x + b;
        self.buf[self.pos] = x + b * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

pub struct Reverb {
    params: Arc<Params>,
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
}

impl Default for Reverb {
    fn default() -> Self {
        let mut r = Self {
            params: Params::new(vec![
                ParamSpec::new("size", "Size", 0.0, 1.0, 0.6, "").primary(),
                ParamSpec::new("damping", "Damping", 0.0, 1.0, 0.4, ""),
                ParamSpec::new("mix", "Mix", 0.0, 1.0, 0.3, "").primary(),
            ]),
            combs: Vec::new(),
            allpasses: Vec::new(),
        };
        r.prepare(48_000.0, 512);
        r
    }
}

impl Effect for Reverb {
    effect_meta!("core.reverb", "Reverb");
    fn prepare(&mut self, sr: f32, _: usize) {
        let scale = sr / 44_100.0;
        let n = |x: usize| ((x as f32 * scale) as usize).max(1);
        self.combs = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617]
            .iter()
            .map(|&l| Comb { buf: vec![0.0; n(l)], pos: 0, store: 0.0 })
            .collect();
        self.allpasses = [556, 441, 341, 225].iter().map(|&l| Allpass { buf: vec![0.0; n(l)], pos: 0 }).collect();
    }
    fn process(&mut self, buf: &mut [f32]) {
        let fb = 0.7 + self.params.get(0) * 0.28;
        let damp = self.params.get(1) * 0.4;
        let mix = self.params.get(2);
        for s in buf.iter_mut() {
            let x = *s * 0.015;
            let mut y = 0.0;
            for c in &mut self.combs {
                y += c.run(x, fb, damp);
            }
            for a in &mut self.allpasses {
                y = a.run(y);
            }
            *s = *s * (1.0 - mix * 0.5) + y * mix * 3.0;
        }
    }
    fn reset(&mut self) {
        for c in &mut self.combs {
            c.buf.iter_mut().for_each(|s| *s = 0.0);
            c.store = 0.0;
        }
        for a in &mut self.allpasses {
            a.buf.iter_mut().for_each(|s| *s = 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn sine(hz: f32, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| (2.0 * PI * hz * i as f32 / SR).sin() * amp).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn run(fx: &mut dyn Effect, mut x: Vec<f32>) -> Vec<f32> {
        fx.prepare(SR, 512);
        for b in x.chunks_mut(256) {
            fx.process(b);
        }
        x
    }

    #[test]
    fn gain_scales() {
        let mut g = Gain::default();
        g.params.set(0, -6.0206);
        let out = run(&mut g, vec![1.0; 4]);
        assert!((out[0] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn gate_silences_quiet_and_passes_loud() {
        let mut g = NoiseGate::default();
        let quiet = run(&mut g, sine(200.0, 24_000, 0.001));
        assert!(rms(&quiet[12_000..]) < 1e-5);
        let mut g = NoiseGate::default();
        let loud = run(&mut g, sine(200.0, 24_000, 0.3));
        assert!(rms(&loud[12_000..]) > 0.2);
    }

    #[test]
    fn low_pass_cuts_highs_keeps_lows() {
        let mut f = Filter::default();
        f.params.set(1, 500.0);
        let hi = run(&mut f, sine(8_000.0, 9_600, 0.5));
        let mut f = Filter::default();
        f.params.set(1, 500.0);
        let lo = run(&mut f, sine(100.0, 9_600, 0.5));
        assert!(rms(&hi[4_800..]) < 0.02);
        assert!(rms(&lo[4_800..]) > 0.3);
    }

    #[test]
    fn radio_eq_keeps_mids_cuts_lows() {
        let mut r = RadioEq::default();
        let mid = run(&mut r, sine(1_200.0, 9_600, 0.3));
        let mut r = RadioEq::default();
        let low = run(&mut r, sine(60.0, 9_600, 0.3));
        assert!(rms(&mid[4_800..]) > rms(&low[4_800..]) * 10.0);
    }

    #[test]
    fn echo_repeats_after_delay() {
        let mut e = Echo::default();
        e.params.set(0, 100.0);
        e.params.set(2, 1.0);
        let mut x = vec![0.0; 10_000];
        x[0] = 1.0;
        let out = run(&mut e, x);
        assert!((out[4_800] - 1.0).abs() < 1e-3, "echo at 100 ms");
        assert!(out[4_801..9_599].iter().all(|s| s.abs() < 1e-6));
    }

    #[test]
    fn crusher_quantizes() {
        let mut c = Crusher::default();
        c.params.set(0, 2.0);
        c.params.set(1, 1.0);
        let out = run(&mut c, vec![0.3, 0.8, -0.6]);
        assert_eq!(out, vec![0.5, 1.0, -0.5]);
    }

    #[test]
    fn everything_stays_finite_on_noise() {
        let fxs: Vec<Box<dyn Effect>> = vec![
            Box::new(Gain::default()),
            Box::new(NoiseGate::default()),
            Box::new(Filter::default()),
            Box::new(RadioEq::default()),
            Box::new(Drive::default()),
            Box::new(Echo::default()),
            Box::new(Robot::default()),
            Box::new(Crusher::default()),
            Box::new(Reverb::default()),
        ];
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..48_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 * 1.8 - 0.9
            })
            .collect();
        for mut fx in fxs {
            let out = run(fx.as_mut(), noise.clone());
            assert!(out.iter().all(|s| s.is_finite() && s.abs() < 8.0), "{} blew up", fx.id());
        }
    }
}
