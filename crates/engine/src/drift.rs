//! Plays audio that arrives on another clock (a captured program, a stream
//! decoder) without clicks or a growing delay.
//!
//! The writer pushes mono samples into a ring buffer at its own pace. The
//! reader, on the audio thread, keeps the buffer near a target fill by
//! playing very slightly faster or slower (at most ±0.5 %, inaudible), and
//! falls back to silence while it waits for enough audio to start.

use rtrb::{Consumer, Producer, RingBuffer};

/// How far the playback rate may bend to follow the writer's clock.
const MAX_BEND: f64 = 0.005;
/// Local buffer the reader interpolates from.
const LOCAL: usize = 8192;

pub fn drift_ring(capacity: usize) -> (Producer<f32>, Consumer<f32>) {
    RingBuffer::new(capacity)
}

pub struct DriftReader {
    rx: Consumer<f32>,
    /// Samples taken from the ring but not yet played.
    buf: Vec<f32>,
    /// Read position in `buf` (fractional).
    pos: f64,
    /// The fill (ring + local) the reader steers toward, in samples.
    target: usize,
    /// True while waiting to build up `target` before playing.
    priming: bool,
    /// Smoothed fill, so the rate changes slowly.
    fill_avg: f64,
    pub underruns: u64,
}

impl DriftReader {
    /// `target` is the delay kept in hand, in samples (e.g. 30 ms worth).
    pub fn new(rx: Consumer<f32>, target: usize) -> Self {
        Self { rx, buf: Vec::with_capacity(LOCAL), pos: 0.0, target: target.max(64), priming: true, fill_avg: target as f64, underruns: 0 }
    }

    pub fn set_target(&mut self, target: usize) {
        self.target = target.max(64);
    }

    fn fill(&self) -> usize {
        self.rx.slots() + self.buf.len().saturating_sub(self.pos as usize)
    }

    /// Drops everything buffered (after a seek or a source change).
    pub fn flush(&mut self) {
        let n = self.rx.slots();
        if let Ok(chunk) = self.rx.read_chunk(n) {
            chunk.commit_all();
        }
        self.buf.clear();
        self.pos = 0.0;
        self.priming = true;
    }

    /// Writes one block into `out` (added to whatever is there). Returns
    /// false if nothing was played.
    pub fn render(&mut self, out: &mut [f32]) -> bool {
        // Move what has arrived into the local buffer, compacting first.
        let used = (self.pos as usize).min(self.buf.len());
        if used > 0 {
            self.buf.drain(..used);
            self.pos -= used as f64;
        }
        let room = LOCAL - self.buf.len();
        let take = self.rx.slots().min(room);
        if take > 0 {
            if let Ok(chunk) = self.rx.read_chunk(take) {
                let (a, b) = chunk.as_slices();
                self.buf.extend_from_slice(a);
                self.buf.extend_from_slice(b);
                chunk.commit_all();
            }
        }
        let fill = self.fill();
        if self.priming {
            if fill < self.target {
                return false;
            }
            self.priming = false;
            self.fill_avg = fill as f64;
        }
        // Far too much buffered (the reader was paused, or a burst arrived):
        // jump forward to the target instead of bending for minutes.
        if fill > self.target * 4 + out.len() {
            let skip = (fill - self.target) as f64;
            let local_left = self.buf.len() as f64 - self.pos;
            if skip <= local_left {
                self.pos += skip;
            } else {
                let from_ring = ((skip - local_left) as usize).min(self.rx.slots());
                if let Ok(chunk) = self.rx.read_chunk(from_ring) {
                    chunk.commit_all();
                }
                self.pos = self.buf.len() as f64;
            }
            self.fill_avg = self.target as f64;
        }
        self.fill_avg += (self.fill() as f64 - self.fill_avg) * 0.05;
        let err = (self.fill_avg - self.target as f64) / self.target as f64;
        let ratio = 1.0 + (err * 0.02).clamp(-MAX_BEND, MAX_BEND);

        let mut played = false;
        for o in out.iter_mut() {
            let i = self.pos as usize;
            if i + 1 >= self.buf.len() {
                // Ran dry mid-block: silence for the rest, then build up again.
                self.underruns += 1;
                self.priming = true;
                break;
            }
            let f = (self.pos - i as f64) as f32;
            *o += self.buf[i] + (self.buf[i + 1] - self.buf[i]) * f;
            self.pos += ratio;
            played = true;
        }
        played
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(writer_rate: f64, blocks: usize) -> (DriftReader, Vec<f32>) {
        let (mut tx, rx) = drift_ring(48_000);
        let mut r = DriftReader::new(rx, 1440);
        let mut out_all = Vec::new();
        let mut owed = 0.0;
        let mut phase = 0.0f64;
        for _ in 0..blocks {
            // The writer delivers 480 * writer_rate samples per reader block.
            owed += 480.0 * writer_rate;
            while owed >= 1.0 {
                let _ = tx.push((phase * 0.05).sin() as f32 * 0.5);
                phase += 1.0;
                owed -= 1.0;
            }
            let mut out = vec![0.0; 480];
            r.render(&mut out);
            out_all.extend(out);
        }
        (r, out_all)
    }

    #[test]
    fn follows_a_faster_or_slower_writer_without_dropouts() {
        for rate in [0.998, 1.0, 1.002] {
            let (r, _) = run(rate, 6000); // 60 s of 10 ms blocks
            assert_eq!(r.underruns, 0, "underruns at writer rate {rate}");
            let fill = r.fill();
            assert!(fill > 600 && fill < 3000, "fill drifted to {fill} at writer rate {rate}");
        }
    }

    #[test]
    fn waits_for_enough_audio_then_plays() {
        let (mut tx, rx) = drift_ring(8192);
        let mut r = DriftReader::new(rx, 1000);
        let mut out = vec![0.0; 480];
        for _ in 0..500 {
            tx.push(0.5).unwrap();
        }
        assert!(!r.render(&mut out), "should wait until the target is buffered");
        for _ in 0..1000 {
            tx.push(0.5).unwrap();
        }
        assert!(r.render(&mut out));
        assert!((out[100] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn jumps_ahead_when_far_too_much_is_buffered() {
        let (mut tx, rx) = drift_ring(48_000);
        let mut r = DriftReader::new(rx, 1000);
        for _ in 0..20_000 {
            tx.push(0.1).unwrap();
        }
        let mut out = vec![0.0; 480];
        r.render(&mut out);
        assert!(r.fill() < 2000, "fill {}", r.fill());
    }

    #[test]
    fn flush_drops_everything() {
        let (mut tx, rx) = drift_ring(8192);
        let mut r = DriftReader::new(rx, 100);
        for _ in 0..3000 {
            tx.push(0.3).unwrap();
        }
        let mut out = vec![0.0; 480];
        r.render(&mut out);
        r.flush();
        assert_eq!(r.fill(), 0);
        let mut out = vec![0.0; 480];
        assert!(!r.render(&mut out));
    }
}
