/// Minimal linear-interpolation resampler, used when an output device runs
/// at a different rate than the engine. Good enough for M0; a band-limited
/// resampler can replace it later without changing callers.
pub struct LinearResampler {
    /// Input samples consumed per output sample (in_rate / out_rate).
    step: f64,
    frac: f64,
    prev: f32,
    next: f32,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self { step: in_rate as f64 / out_rate as f64, frac: 1.0, prev: 0.0, next: 0.0 }
    }

    pub fn step(&self) -> f64 {
        self.step
    }

    pub fn is_passthrough(&self) -> bool {
        self.step == 1.0
    }

    /// Produces one output sample, pulling input as needed. The bool is
    /// true if `pull` ran dry (the missing input is treated as silence).
    #[inline]
    pub fn next_sample(&mut self, mut pull: impl FnMut() -> Option<f32>) -> (f32, bool) {
        let mut starved = false;
        while self.frac >= 1.0 {
            self.prev = self.next;
            self.next = match pull() {
                Some(s) => s,
                None => {
                    starved = true;
                    0.0
                }
            };
            self.frac -= 1.0;
        }
        let out = self.prev + (self.next - self.prev) * self.frac as f32;
        self.frac += self.step;
        (out, starved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(rs: &mut LinearResampler, input: &[f32], n_out: usize) -> Vec<f32> {
        let mut it = input.iter().copied();
        (0..n_out).map(|_| rs.next_sample(|| it.next()).0).collect()
    }

    #[test]
    fn same_rate_is_one_sample_delay() {
        let mut rs = LinearResampler::new(48_000, 48_000);
        assert!(rs.is_passthrough());
        let out = run(&mut rs, &[1.0, 2.0, 3.0, 4.0], 5);
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn upsampling_doubles_and_interpolates() {
        let mut rs = LinearResampler::new(24_000, 48_000);
        let out = run(&mut rs, &[0.0, 2.0, 4.0], 6);
        assert_eq!(out, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn reports_starvation() {
        let mut rs = LinearResampler::new(48_000, 48_000);
        let (_, starved) = rs.next_sample(|| None);
        assert!(starved);
    }
}
