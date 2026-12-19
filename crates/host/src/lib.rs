//! Ditto's host: storage, settings, presets, hotkeys, modules and the
//! audio engine lifecycle. The desktop app is a thin shell around [`Host`].

pub mod composite;
pub mod cpu;
pub mod extensions;
pub mod host;
pub mod midi;
pub mod hotkeys;
pub mod module;
pub mod presets;
pub mod settings;
pub mod storage;
pub mod wasm_fx;

pub use host::{Host, Meters, Snapshot};
pub use module::{ActionInfo, BusInfo, HostRequest, Module, ModuleCtx, PREVIEW_BUS};
pub use storage::DataDir;
