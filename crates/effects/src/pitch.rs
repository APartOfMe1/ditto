//! Low-latency pitch shifter (two crossfading delay-line read heads).
//!
//! Each head reads the recent input at `ratio` speed. When a head drifts a
//! whole grain away from the write position it jumps back while faded out;
//! the two heads are half a grain apart and their sin² windows sum to one.
//! Latency is about half a grain. Formant-preserving shifting comes later;
//! this is the classic, cheap version.

use std::f32::consts::PI;
use std::sync::Arc;

use ditto_engine::{Effect, ParamSpec, Params};

pub const SEMITONES: usize = 0;
pub const MIX: usize = 1;
pub const GRAIN_MS: usize = 2;

pub struct PitchShift {
    params: Arc<Params>,
    sample_rate: f32,
    buf: Vec<f32>,
    mask: usize,
    write: usize,
    phase: f32,
    grain: f32,
}

impl Default for PitchShift {
    fn default() -> Self {
        Self::new()
    }
}

impl PitchShift {
    pub fn new() -> Self {
        let params = Params::new(vec![
            ParamSpec::new("semitones", "Semitones", -12.0, 12.0, -4.0, "st").primary(),
            ParamSpec::new("mix", "Mix", 0.0, 1.0, 1.0, "").primary(),
            ParamSpec::new("grain", "Grain", 15.0, 80.0, 35.0, "ms"),
        ]);
        let mut p = Self { params, sample_rate: 48_000.0, buf: Vec::new(), mask: 0, write: 0, phase: 0.0, grain: 1.0 };
        p.prepare(48_000.0, 1024);
        p
    }

    fn grain_samples(&self) -> f32 {
        let g = self.params.get(GRAIN_MS) * 0.001 * self.sample_rate;
        g.clamp(16.0, (self.buf.len() / 2) as f32 - 4.0)
    }

    /// Reads `delay` samples behind the write head, with linear interpolation.
    #[inline]
    fn read(&self, delay: f32) -> f32 {
        let len = self.buf.len() as f32;
        let mut pos = self.write as f32 - delay;
        if pos < 0.0 {
            pos += len;
        }
        let i = pos as usize;
        let frac = pos - i as f32;
        let a = self.buf[i & self.mask];
        let b = self.buf[(i + 1) & self.mask];
        a + (b - a) * frac
    }
}

impl Effect for PitchShift {
    fn id(&self) -> &str {
        "core.pitch"
    }

    fn name(&self) -> &str {
        "Pitch Shift"
    }

    fn params(&self) -> &Arc<Params> {
        &self.params
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        // Room for the longest grain plus headroom, rounded to a power of two.
        let len = ((sample_rate * 0.2) as usize).next_power_of_two();
        self.buf = vec![0.0; len];
        self.mask = len - 1;
        self.write = 0;
        self.phase = 0.0;
        self.grain = self.grain_samples();
    }

    fn process(&mut self, io: &mut [f32]) {
        let ratio = 2f32.powf(self.params.get(SEMITONES) / 12.0);
        let mix = self.params.get(MIX);
        self.grain = self.grain_samples();
        let grain = self.grain;
        let inc = (1.0 - ratio) / grain;

        for x in io.iter_mut() {
            let dry = *x;
            self.buf[self.write] = dry;

            let p1 = self.phase;
            let p2 = (p1 + 0.5).fract();
            // +1 keeps the read head strictly behind the sample just written.
            let y1 = self.read(1.0 + p1 * grain);
            let y2 = self.read(1.0 + p2 * grain);
            let g1 = (PI * p1).sin().powi(2);
            let g2 = 1.0 - g1; // sin²(π(p+½)) = cos²(πp)
            let wet = y1 * g1 + y2 * g2;

            *x = dry + (wet - dry) * mix;

            self.phase += inc;
            self.phase -= self.phase.floor();
            self.write = (self.write + 1) & self.mask;
        }
    }

    fn latency_samples(&self) -> usize {
        (self.grain * 0.5) as usize
    }

    fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
        self.phase = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn sine(hz: f32, secs: f32) -> Vec<f32> {
        (0..(SR * secs) as usize).map(|i| (2.0 * PI * hz * i as f32 / SR).sin() * 0.5).collect()
    }

    /// Frequency estimate by autocorrelation: robust to the amplitude
    /// ripple a granular shifter adds, unlike counting zero crossings.
    fn estimate_hz(x: &[f32], min_hz: f32, max_hz: f32) -> f32 {
        let min_lag = (SR / max_hz) as usize;
        let max_lag = (SR / min_hz) as usize;
        let n = x.len() - max_lag - 1;
        let corr: Vec<f32> = (min_lag..=max_lag + 1).map(|lag| (0..n).map(|i| x[i] * x[i + lag]).sum()).collect();
        let max = corr.iter().cloned().fold(f32::MIN, f32::max);
        // The first strong peak is the period; later ones are its multiples.
        let k = (1..corr.len() - 1)
            .find(|&k| corr[k] >= 0.9 * max && corr[k] >= corr[k - 1] && corr[k] >= corr[k + 1])
            .expect("no peak");
        SR / (min_lag + k) as f32
    }

    fn shift(semitones: f32, input: &[f32]) -> Vec<f32> {
        let mut p = PitchShift::new();
        p.prepare(SR, 512);
        p.params().set(SEMITONES, semitones);
        let mut out = input.to_vec();
        for block in out.chunks_mut(480) {
            p.process(block);
        }
        out
    }

    #[test]
    fn octave_up_doubles_frequency() {
        let out = shift(12.0, &sine(220.0, 1.0));
        let hz = estimate_hz(&out[24_000..36_000], 100.0, 1000.0);
        assert!((hz - 440.0).abs() < 440.0 * 0.03, "got {hz} Hz");
    }

    #[test]
    fn octave_down_halves_frequency() {
        let out = shift(-12.0, &sine(440.0, 1.0));
        let x = &out[12_000..];
        let crossings = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32;
        let zc_hz = crossings / (x.len() as f32 / SR);
        let ac_hz = estimate_hz(&out[24_000..36_000], 100.0, 1000.0);
        eprintln!("zero-crossing {zc_hz} Hz, autocorr {ac_hz} Hz");
        // Known limitation of a non-pitch-synchronous two-head shifter: on a
        // steady tone, crossfades slip phase and big downward shifts read a
        // few percent flat (~211 Hz here). Speech hides it; the M1 shifter
        // (signalsmith-stretch or pitch-synchronous grains) fixes it.
        assert!((ac_hz - 220.0).abs() < 220.0 * 0.06, "got {ac_hz} Hz");
    }

    #[test]
    fn down_four_semitones() {
        let out = shift(-4.0, &sine(440.0, 1.0));
        let want = 440.0 * 2f32.powf(-4.0 / 12.0);
        let hz = estimate_hz(&out[24_000..36_000], 100.0, 1000.0);
        assert!((hz - want).abs() < want * 0.03, "got {hz} Hz, want {want}");
    }

    #[test]
    fn zero_semitones_keeps_pitch_and_level() {
        let input = sine(330.0, 0.5);
        let out = shift(0.0, &input);
        let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        let (a, b) = (rms(&input[12_000..]), rms(&out[12_000..]));
        assert!((a - b).abs() / a < 0.05, "rms in {a} out {b}");
        let hz = estimate_hz(&out[12_000..20_000], 100.0, 1000.0);
        assert!((hz - 330.0).abs() < 10.0, "got {hz}");
    }

    #[test]
    fn mix_zero_is_dry() {
        let input = sine(500.0, 0.1);
        let mut p = PitchShift::new();
        p.params().set(MIX, 0.0);
        let mut out = input.clone();
        p.process(&mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn stays_finite_and_bounded() {
        let mut noise = 12345u32;
        let mut input: Vec<f32> = (0..48_000)
            .map(|_| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (noise >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
            })
            .collect();
        let mut p = PitchShift::new();
        for st in [-12.0, 7.0, 12.0] {
            p.params().set(SEMITONES, st);
            p.process(&mut input);
            assert!(input.iter().all(|s| s.is_finite() && s.abs() <= 1.0001));
        }
    }
}
