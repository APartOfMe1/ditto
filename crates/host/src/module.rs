//! Modules are features with their own page, audio buses, actions and
//! storage: the Voice Library, Time-Warp, the Vocoder and extensions.
//! Built-in modules use exactly this interface.

use anyhow::Result;
use ditto_engine::{BusState, Node};
use serde::Serialize;
use serde_json::Value;

use crate::storage::DataDir;

#[derive(Clone, Debug, Serialize)]
pub struct ActionInfo {
    pub id: String,
    pub name: String,
    pub module: String,
    /// True if the action cares about release (hold-to-do).
    pub hold: bool,
}

impl ActionInfo {
    pub fn new(module: &str, id: &str, name: &str, hold: bool) -> Self {
        Self { id: id.into(), name: name.into(), module: module.into(), hold }
    }
}

/// The shared "only you hear it" channel. A module bus with this id plays
/// into it instead of getting a mixer channel of its own; its name and
/// default are the host's.
pub const PREVIEW_BUS: &str = "preview";

#[derive(Clone, Debug)]
pub struct BusInfo {
    pub id: String,
    pub name: String,
    pub default: BusState,
}

/// Something a module asks the host to do.
#[derive(Clone, Debug)]
pub enum HostRequest {
    /// Re-read the module's buses and restart audio.
    RebuildAudio,
    /// Re-read the module's actions (e.g. a clip got a hotkey).
    RefreshActions,
    /// Short message shown to the user.
    Toast(String),
}

/// What a module can reach while handling a call.
pub struct ModuleCtx<'a> {
    pub data: &'a DataDir,
    pub sample_rate: u32,
    /// The module's persisted settings (a JSON object it owns).
    pub settings: &'a mut Value,
    events: &'a mut Vec<(String, Value)>,
    requests: &'a mut Vec<HostRequest>,
    module_id: &'a str,
}

impl<'a> ModuleCtx<'a> {
    pub fn new(
        module_id: &'a str,
        data: &'a DataDir,
        sample_rate: u32,
        settings: &'a mut Value,
        events: &'a mut Vec<(String, Value)>,
        requests: &'a mut Vec<HostRequest>,
    ) -> Self {
        Self { data, sample_rate, settings, events, requests, module_id }
    }

    /// Sends an event to the UI as `<module id>:<name>`.
    pub fn emit(&mut self, name: &str, payload: Value) {
        self.events.push((format!("{}:{}", self.module_id, name), payload));
    }

    /// Sends an event under its own name, e.g. `overlay:open` for the app shell.
    pub fn emit_global(&mut self, name: &str, payload: Value) {
        self.events.push((name.to_string(), payload));
    }

    pub fn module_id(&self) -> &str {
        self.module_id
    }

    pub fn request(&mut self, r: HostRequest) {
        self.requests.push(r);
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.requests.push(HostRequest::Toast(msg.into()));
    }
}

pub trait Module: Send {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    /// Hotkey actions. `settings` is the module's persisted settings object.
    fn actions(&self, _settings: &Value) -> Vec<ActionInfo> {
        Vec::new()
    }
    /// Fresh audio nodes, created each time the engine starts.
    fn buses(&mut self) -> Vec<(BusInfo, Box<dyn Node>)> {
        Vec::new()
    }
    fn on_engine_started(&mut self, _sample_rate: u32) {}
    fn on_action(&mut self, _action: &str, _pressed: bool, _ctx: &mut ModuleCtx) {}
    /// A command from the module's page (or another module / extension).
    fn call(&mut self, cmd: &str, args: Value, ctx: &mut ModuleCtx) -> Result<Value>;
    /// Called about 20 times a second on the host thread.
    fn tick(&mut self, _ctx: &mut ModuleCtx) {}
}
