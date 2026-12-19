use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use serde::Serialize;

/// How a parameter is shown and edited.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParamKind {
    Float,
    Int,
    Bool,
    /// The value is an index into `options`.
    Enum { options: Vec<String> },
}

/// Declarative description of one effect parameter. The UI builds its
/// controls from these, so an effect needs no UI code of its own.
#[derive(Clone, Debug, Serialize)]
pub struct ParamSpec {
    pub id: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: String,
    pub kind: ParamKind,
    /// Show as a knob on the effect tile (otherwise only in the detail panel).
    pub primary: bool,
}

impl ParamSpec {
    pub fn new(id: &str, name: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        Self { id: id.into(), name: name.into(), min, max, default, unit: unit.into(), kind: ParamKind::Float, primary: false }
    }
    pub fn int(mut self) -> Self {
        self.kind = ParamKind::Int;
        self
    }
    pub fn toggle(id: &str, name: &str, default: bool) -> Self {
        Self { kind: ParamKind::Bool, ..Self::new(id, name, 0.0, 1.0, default as u8 as f32, "") }
    }
    pub fn choice(id: &str, name: &str, options: &[&str], default: usize) -> Self {
        let max = (options.len().max(1) - 1) as f32;
        Self {
            kind: ParamKind::Enum { options: options.iter().map(|s| s.to_string()).collect() },
            ..Self::new(id, name, 0.0, max, default as f32, "")
        }
    }
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
}

/// Lock-free parameter values shared between the UI and the audio thread.
pub struct Params {
    specs: Vec<ParamSpec>,
    values: Vec<AtomicU32>,
}

impl Params {
    pub fn new(specs: Vec<ParamSpec>) -> Arc<Self> {
        let values = specs.iter().map(|s| AtomicU32::new(s.default.to_bits())).collect();
        Arc::new(Self { specs, values })
    }

    pub fn specs(&self) -> &[ParamSpec] {
        &self.specs
    }

    pub fn len(&self) -> usize {
        self.specs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.specs.iter().position(|s| s.id == id)
    }

    /// Real-time safe read.
    #[inline]
    pub fn get(&self, index: usize) -> f32 {
        f32::from_bits(self.values[index].load(Ordering::Relaxed))
    }

    #[inline]
    pub fn get_bool(&self, index: usize) -> bool {
        self.get(index) >= 0.5
    }

    #[inline]
    pub fn get_index(&self, index: usize) -> usize {
        self.get(index).round().max(0.0) as usize
    }

    /// Sets a value, clamped to the parameter's range (and rounded for
    /// int, bool and enum kinds). Returns the stored value.
    pub fn set(&self, index: usize, value: f32) -> f32 {
        let spec = &self.specs[index];
        let mut v = if value.is_finite() { value.clamp(spec.min, spec.max) } else { spec.default };
        if spec.kind != ParamKind::Float {
            v = v.round();
        }
        self.values[index].store(v.to_bits(), Ordering::Relaxed);
        v
    }

    pub fn set_by_id(&self, id: &str, value: f32) -> Option<f32> {
        self.index_of(id).map(|i| self.set(i, value))
    }

    pub fn get_by_id(&self, id: &str) -> Option<f32> {
        self.index_of(id).map(|i| self.get(i))
    }

    pub fn values(&self) -> Vec<(String, f32)> {
        self.specs.iter().enumerate().map(|(i, s)| (s.id.clone(), self.get(i))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_default() {
        let p = Params::new(vec![ParamSpec::new("x", "X", -1.0, 1.0, 0.25, "")]);
        assert_eq!(p.get(0), 0.25);
    }

    #[test]
    fn clamps_rounds_and_rejects_nan() {
        let p = Params::new(vec![
            ParamSpec::new("x", "X", -1.0, 1.0, 0.25, ""),
            ParamSpec::choice("mode", "Mode", &["a", "b", "c"], 1),
            ParamSpec::toggle("on", "On", true),
        ]);
        assert_eq!(p.set(0, 5.0), 1.0);
        assert_eq!(p.set(0, -5.0), -1.0);
        assert_eq!(p.set(0, f32::NAN), 0.25);
        assert_eq!(p.set_by_id("x", 0.5), Some(0.5));
        assert_eq!(p.set_by_id("nope", 0.5), None);
        assert_eq!(p.set(1, 1.6), 2.0);
        assert_eq!(p.set(1, 9.0), 2.0);
        assert_eq!(p.get_index(1), 2);
        assert!(p.get_bool(2));
    }
}
