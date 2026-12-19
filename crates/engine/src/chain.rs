use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::effect::Effect;

/// One effect in a chain, with its own on/off switch.
pub struct Slot {
    pub effect: Box<dyn Effect>,
    pub enabled: Arc<AtomicBool>,
}

/// An ordered list of effects with a global bypass switch.
pub struct Chain {
    slots: Vec<Slot>,
    bypass: Arc<AtomicBool>,
}

impl Chain {
    pub fn new(effects: Vec<Box<dyn Effect>>) -> Self {
        let slots = effects.into_iter().map(|effect| Slot { effect, enabled: Arc::new(AtomicBool::new(true)) }).collect();
        Self { slots, bypass: Arc::new(AtomicBool::new(false)) }
    }

    pub fn from_slots(slots: Vec<Slot>, bypass: Arc<AtomicBool>) -> Self {
        Self { slots, bypass }
    }

    pub fn into_slots(self) -> Vec<Slot> {
        self.slots
    }

    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    /// Handle for toggling bypass from another thread.
    pub fn bypass_handle(&self) -> Arc<AtomicBool> {
        self.bypass.clone()
    }

    pub fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        for s in &mut self.slots {
            s.effect.prepare(sample_rate, max_block);
        }
    }

    #[inline]
    pub fn process(&mut self, buf: &mut [f32]) {
        if self.bypass.load(Ordering::Relaxed) {
            return;
        }
        for s in &mut self.slots {
            if s.enabled.load(Ordering::Relaxed) {
                s.effect.process(buf);
            }
        }
    }

    pub fn latency_samples(&self) -> usize {
        if self.bypass.load(Ordering::Relaxed) {
            return 0;
        }
        self.slots.iter().filter(|s| s.enabled.load(Ordering::Relaxed)).map(|s| s.effect.latency_samples()).sum()
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{ParamSpec, Params};

    struct Gain(Arc<Params>);
    impl Effect for Gain {
        fn id(&self) -> &'static str {
            "test.gain"
        }
        fn name(&self) -> &'static str {
            "Gain"
        }
        fn params(&self) -> &Arc<Params> {
            &self.0
        }
        fn prepare(&mut self, _: f32, _: usize) {}
        fn process(&mut self, buf: &mut [f32]) {
            let g = self.0.get(0);
            buf.iter_mut().for_each(|s| *s *= g);
        }
        fn latency_samples(&self) -> usize {
            3
        }
    }

    fn gain(v: f32) -> Box<dyn Effect> {
        let p = Params::new(vec![ParamSpec::new("g", "G", 0.0, 4.0, v, "")]);
        Box::new(Gain(p))
    }

    #[test]
    fn runs_in_order_bypasses_and_skips_disabled() {
        let mut c = Chain::new(vec![gain(2.0), gain(3.0)]);
        let mut buf = [1.0f32; 4];
        c.process(&mut buf);
        assert_eq!(buf, [6.0; 4]);
        assert_eq!(c.latency_samples(), 6);

        c.slots()[1].enabled.store(false, Ordering::Relaxed);
        let mut buf = [1.0f32; 4];
        c.process(&mut buf);
        assert_eq!(buf, [2.0; 4]);
        assert_eq!(c.latency_samples(), 3);

        c.bypass_handle().store(true, Ordering::Relaxed);
        let mut buf = [1.0f32; 4];
        c.process(&mut buf);
        assert_eq!(buf, [1.0; 4]);
        assert_eq!(c.latency_samples(), 0);
    }
}
