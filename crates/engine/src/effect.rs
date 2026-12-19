use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

use crate::params::{ParamSpec, Params};

/// A DSP block in the voice chain. Built-in effects and extension effects
/// implement the same trait.
pub trait Effect: Send {
    /// Stable id, e.g. `core.pitch`. Presets refer to effects by this.
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn version(&self) -> u32 {
        1
    }
    /// Shared parameter store; the UI writes, `process` reads.
    fn params(&self) -> &Arc<Params>;
    /// Called before audio starts and whenever the sample rate changes. May allocate.
    fn prepare(&mut self, sample_rate: f32, max_block: usize);
    /// Processes mono samples in place. Must not allocate, lock or block.
    fn process(&mut self, buf: &mut [f32]);
    fn latency_samples(&self) -> usize {
        0
    }
    fn reset(&mut self) {}
}

/// What the UI and preset system know about an effect without creating it.
#[derive(Clone, Debug, Serialize)]
pub struct EffectInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub version: u32,
    pub author: String,
    pub params: Vec<ParamSpec>,
}

pub type EffectFactory = Arc<dyn Fn() -> Box<dyn Effect> + Send + Sync>;

/// Every effect the app can create, built-in or from extensions.
#[derive(Default, Clone)]
pub struct EffectRegistry {
    entries: BTreeMap<String, (EffectInfo, EffectFactory)>,
}

impl EffectRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a factory. The info (including parameter specs) is read
    /// from one instance, so it can never disagree with the effect itself.
    pub fn register(&mut self, category: &str, description: &str, author: &str, factory: EffectFactory) {
        let fx = factory();
        let info = EffectInfo {
            id: fx.id().to_string(),
            name: fx.name().to_string(),
            category: category.to_string(),
            description: description.to_string(),
            version: fx.version(),
            author: author.to_string(),
            params: fx.params().specs().to_vec(),
        };
        self.entries.insert(info.id.clone(), (info, factory));
    }

    /// Lets the caller reword what effects are called (built-ins take their
    /// names from the app's text file).
    pub fn retext(&mut self, mut f: impl FnMut(&mut EffectInfo)) {
        for (info, _) in self.entries.values_mut() {
            f(info);
        }
    }

    pub fn create(&self, id: &str) -> Option<Box<dyn Effect>> {
        self.entries.get(id).map(|(_, f)| f())
    }

    pub fn info(&self, id: &str) -> Option<&EffectInfo> {
        self.entries.get(id).map(|(i, _)| i)
    }

    pub fn list(&self) -> Vec<EffectInfo> {
        self.entries.values().map(|(i, _)| i.clone()).collect()
    }

    pub fn unregister(&mut self, id: &str) {
        self.entries.remove(id);
    }
}
