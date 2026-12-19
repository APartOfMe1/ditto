use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Counters written by the audio threads and read by the UI.
#[derive(Default)]
pub struct EngineStats {
    pub sample_rate: AtomicU32,
    /// Latency of the effect chain, in samples.
    pub chain_latency: AtomicU32,
    pub in_block: AtomicU32,
    /// Peak of the last input block before effects, as f32 bits.
    pub in_peak: AtomicU32,
    /// Peak of the last block after effects, as f32 bits.
    pub out_peak: AtomicU32,
    /// Peak of the last monitor (EAR) block, as f32 bits.
    pub ear_peak: AtomicU32,
    pub overruns: AtomicU64,
}

impl EngineStats {
    pub fn in_peak(&self) -> f32 {
        f32::from_bits(self.in_peak.load(Ordering::Relaxed))
    }
    pub fn out_peak(&self) -> f32 {
        f32::from_bits(self.out_peak.load(Ordering::Relaxed))
    }
    pub fn ear_peak(&self) -> f32 {
        f32::from_bits(self.ear_peak.load(Ordering::Relaxed))
    }
}

/// Counters for one output device ("send" or "monitor").
#[derive(Default)]
pub struct SinkStats {
    /// Frames per output callback, at the device's own rate.
    pub out_block: AtomicU32,
    /// Engine-rate samples waiting in the ring after the last callback.
    pub buffered: AtomicU32,
    pub underruns: AtomicU64,
    /// Samples dropped to stop latency creeping up when clocks drift.
    pub dropped: AtomicU64,
}

pub fn to_db(x: f32) -> f32 {
    if x <= 1e-6 {
        -120.0
    } else {
        20.0 * x.log10()
    }
}
