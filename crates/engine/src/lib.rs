//! Ditto's real-time audio engine.
//!
//! Audio thread rules: no allocation, no locks and no I/O inside callbacks.
//! Control values cross threads through atomics ([`params::Params`]) and
//! audio crosses streams through lock-free ring buffers.

pub mod chain;
pub mod drift;
pub mod effect;
pub mod graph;
pub mod io;
pub mod loopback;
pub mod params;
pub mod resample;
pub mod stats;
#[cfg(windows)]
pub mod wasapi;

pub use chain::Chain;
pub use effect::{Effect, EffectFactory, EffectInfo, EffectRegistry};
pub use graph::{Bus, BusControl, BusState, DuckControl, DuckSettings, Graph, GraphCmd, GraphHandle, Node};
pub use params::{ParamKind, ParamSpec, Params};
