//! MIDI controllers: notes and CCs drive the same actions as hotkeys, and CCs
//! can also move effect parameters and bus volumes.

use std::sync::mpsc::Sender;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

use crate::hotkeys::HotkeyEvent;
use ditto_strings::tr;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MidiBinding {
    /// `note:60`, `cc:7` (any channel), or with a channel: `cc:7@2`.
    pub msg: String,
    /// An action id, `param:<effect id>:<param id>` or `bus:<bus id>`.
    pub target: String,
}

/// Turns raw MIDI bytes into (message id, value 0..1). Notes report velocity
/// (0 = released); CCs report their position.
pub fn parse(bytes: &[u8]) -> Option<(String, u8, f32)> {
    let (&status, rest) = bytes.split_first()?;
    let ch = (status & 0x0F) + 1;
    match (status & 0xF0, rest) {
        (0x90, [note, vel, ..]) => Some((format!("note:{note}"), ch, *vel as f32 / 127.0)),
        (0x80, [note, _, ..]) => Some((format!("note:{note}"), ch, 0.0)),
        (0xB0, [cc, val, ..]) => Some((format!("cc:{cc}"), ch, *val as f32 / 127.0)),
        _ => None,
    }
}

/// Does binding message `b` match an incoming `msg` on channel `ch`?
pub fn matches(b: &str, msg: &str, ch: u8) -> bool {
    match b.split_once('@') {
        Some((m, c)) => m == msg && c.parse::<u8>().ok() == Some(ch),
        None => b == msg,
    }
}

pub fn list_inputs() -> Vec<String> {
    let Ok(m) = midir::MidiInput::new("ditto-list") else { return vec![] };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect()
}

pub struct MidiConnection {
    _conn: midir::MidiInputConnection<()>,
    pub name: String,
}

/// Opens the first input whose name contains `name` and forwards messages.
pub fn connect(name: &str, tx: Sender<HotkeyEvent>) -> Result<MidiConnection> {
    let mut input = midir::MidiInput::new("ditto").map_err(|e| anyhow!("{e}"))?;
    input.ignore(midir::Ignore::All);
    let ports = input.ports();
    let port = ports
        .iter()
        .find(|p| input.port_name(p).is_ok_and(|n| n.to_lowercase().contains(&name.to_lowercase())))
        .ok_or_else(|| anyhow!(tr!("controllers.midi_device_name_isnt_connected", name = name)))?
        .clone();
    let full = input.port_name(&port).unwrap_or_else(|_| name.to_string());
    let conn = input
        .connect(
            &port,
            "ditto-in",
            move |_t, bytes, _| {
                if let Some((msg, ch, value)) = parse(bytes) {
                    let _ = tx.send(HotkeyEvent::Midi { msg, ch, value });
                }
            },
            (),
        )
        .map_err(|e| anyhow!("{e}"))?;
    Ok(MidiConnection { _conn: conn, name: full })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notes_and_ccs() {
        assert_eq!(parse(&[0x90, 60, 127]), Some(("note:60".into(), 1, 1.0)));
        assert_eq!(parse(&[0x91, 60, 0]), Some(("note:60".into(), 2, 0.0)));
        assert_eq!(parse(&[0x80, 61, 40]), Some(("note:61".into(), 1, 0.0)));
        let (m, ch, v) = parse(&[0xB3, 7, 64]).unwrap();
        assert_eq!((m.as_str(), ch), ("cc:7", 4));
        assert!((v - 0.504).abs() < 0.01);
        assert_eq!(parse(&[0xF8]), None);
    }

    #[test]
    fn channel_filters() {
        assert!(matches("cc:7", "cc:7", 3));
        assert!(matches("cc:7@3", "cc:7", 3));
        assert!(!matches("cc:7@2", "cc:7", 3));
        assert!(!matches("note:7", "cc:7", 1));
    }
}
