use std::collections::BTreeMap;

use ditto_engine::BusState;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioSettings {
    /// Device names (or unique parts of them). None = Windows default mic.
    pub input: Option<String>,
    /// Where others hear you. None = "CABLE Input" if present.
    pub send: Option<String>,
    /// Your headphones. None = Windows default output.
    pub monitor: Option<String>,
    pub monitor_enabled: bool,
    pub buffer_frames: Option<u32>,
    /// Use the low-latency WASAPI backend (falls back to the standard one
    /// if a device refuses).
    pub low_latency: bool,
    /// With low latency: open the mic in exclusive mode (shortest periods;
    /// no other app can use the mic while Ditto runs).
    pub exclusive_mic: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { input: None, send: None, monitor: None, monitor_enabled: true, buffer_frames: None, low_latency: false, exclusive_mic: false }
    }
}

/// MIDI controllers and the remote-control API.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ControlSettings {
    /// Part of the MIDI input's name. None = MIDI off.
    pub midi_input: Option<String>,
    pub midi: Vec<crate::midi::MidiBinding>,
    /// Local HTTP API for Stream Deck, scripts and the phone remote.
    pub remote_enabled: bool,
    /// Listen on the network (phone remote), not just this PC.
    pub remote_lan: bool,
    pub remote_port: u16,
    pub remote_token: String,
}

impl Default for ControlSettings {
    fn default() -> Self {
        Self { midi_input: None, midi: Vec::new(), remote_enabled: false, remote_lan: false, remote_port: 17425, remote_token: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Binding {
    pub action: String,
    pub chord: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Appearance {
    /// Folder name under `themes/`, or "studio" for the built-in look.
    pub theme: String,
    pub compact: bool,
    /// Where the now-playing player sits: "strip" (a bar along the bottom),
    /// "page" (floating in the middle of the page) or "sidebar".
    pub player_position: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { theme: "studio".into(), compact: false, player_position: "strip".into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioSettings,
    pub buses: BTreeMap<String, BusState>,
    pub active_preset: String,
    pub bypass: bool,
    pub hotkeys: Vec<Binding>,
    pub appearance: Appearance,
    pub start_minimized: bool,
    /// The welcome tour has been finished or skipped (it opens on first launch until then).
    pub tour_done: bool,
    pub controls: ControlSettings,
    /// Free-form settings owned by modules, keyed by module id.
    pub modules: BTreeMap<String, serde_json::Value>,
    /// Lower the voice on the mic while clips or songs play (off by default).
    pub ducking: ditto_engine::DuckSettings,
    /// Look for new versions on GitHub (only downloads when asked).
    pub check_updates: bool,
    /// The version the user chose to skip, so it isn't offered again.
    pub skip_version: Option<String>,
    /// The version whose "What's new" was last shown.
    pub last_seen_version: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio: AudioSettings::default(),
            buses: BTreeMap::new(),
            active_preset: "radio-pilot".into(),
            bypass: false,
            hotkeys: vec![
                Binding { action: "voice.bypass".into(), chord: "Ctrl+Alt+B".into() },
                Binding { action: "voice.mute".into(), chord: "Ctrl+Alt+M".into() },
                Binding { action: "library.search".into(), chord: "Ctrl+Space".into() },
                Binding { action: "library.record".into(), chord: "Ctrl+Shift+R".into() },
            ],
            appearance: Appearance::default(),
            start_minimized: false,
            tour_done: false,
            controls: ControlSettings::default(),
            modules: BTreeMap::new(),
            ducking: Default::default(),
            check_updates: true,
            skip_version: None,
            last_seen_version: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let s: Settings = serde_json::from_str(r#"{"bypass": true, "audio": {"input": "HyperX"}}"#).unwrap();
        assert!(s.bypass);
        assert_eq!(s.audio.input.as_deref(), Some("HyperX"));
        assert!(s.audio.monitor_enabled);
        assert_eq!(s.appearance.theme, "studio");
        assert!(!s.ducking.enabled, "ducking is off unless turned on");
        assert!(s.check_updates, "update checks are on unless turned off");
    }
}
