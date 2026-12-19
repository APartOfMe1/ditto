//! The tray icon's menu: quick switches for when Ditto is out of sight.
//! It is rebuilt whenever what it shows changes (mute, presets…), so its
//! ticks always match the app.
use std::sync::{Arc, Mutex};

use ditto_host::Host;
use ditto_strings::tr;
use serde_json::json;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Wry};

/// Everything the menu shows; the menu is rebuilt when this changes.
#[derive(Clone, PartialEq, Default)]
pub struct TrayState {
    silenced: bool,
    muted: bool,
    bypass: bool,
    hear: bool,
    preset: String,
    presets: Vec<(String, String)>,
}

pub fn state(h: &Host) -> TrayState {
    TrayState {
        silenced: h.silenced(),
        muted: h.is_muted(),
        bypass: h.bypass(),
        hear: h.current_bus("voice").is_some_and(|b| b.to_ear),
        preset: h.working.preset_id.clone(),
        presets: h.presets.iter().map(|p| (p.id.clone(), p.name.clone())).collect(),
    }
}

/// "Ditto", plus what's switched on that changes what people hear.
pub fn tooltip(s: &TrayState) -> String {
    let mut parts = vec!["Ditto".to_string()];
    if s.silenced {
        parts.push(tr!("app.all_muted"));
    } else if s.muted {
        parts.push(tr!("app.mic_muted_toast"));
    }
    if s.bypass {
        parts.push(tr!("app.tray_clean_voice"));
    } else if let Some((_, name)) = s.presets.iter().find(|(id, _)| *id == s.preset) {
        parts.push(name.clone());
    }
    parts.join(" · ")
}

pub fn build(app: &AppHandle, s: &TrayState) -> tauri::Result<Menu<Wry>> {
    let check = |id: &str, text: String, on: bool| CheckMenuItem::with_id(app, id, text, true, on, None::<&str>);
    let presets = Submenu::with_id(app, "presets", tr!("app.tray_preset"), !s.presets.is_empty())?;
    for (id, name) in &s.presets {
        presets.append(&check(&format!("preset:{id}"), name.clone(), *id == s.preset)?)?;
    }
    Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "show", tr!("app.tray_show"), true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &check("mute_all", tr!("app.mute_all"), s.silenced)?,
            &check("mute_mic", tr!("app.tray_mute_mic"), s.muted)?,
            &check("bypass", tr!("app.tray_clean_voice"), s.bypass)?,
            &check("hear", tr!("app.hear_myself"), s.hear)?,
            &presets,
            &MenuItem::with_id(app, "stop_sounds", tr!("app.tray_stop_sounds"), true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", tr!("app.tray_quit"), true, None::<&str>)?,
        ],
    )
}

/// Runs a menu choice. Returns false for ids it doesn't handle (show, quit).
pub fn on_menu(host: &Arc<Mutex<Host>>, id: &str) -> bool {
    let Ok(mut h) = host.lock() else { return true };
    match id {
        "mute_all" => h.run_action("app.mute_all", true),
        "mute_mic" => h.run_action("voice.mute", true),
        "bypass" => h.run_action("voice.bypass", true),
        "hear" => {
            if let Some(mut b) = h.current_bus("voice") {
                b.to_ear = !b.to_ear;
                let _ = h.set_bus("voice", b);
            }
        }
        "stop_sounds" => {
            for (module, cmd) in [("library", "stop"), ("timewarp", "stop"), ("vocoder", "pause")] {
                let _ = h.module_call(module, cmd, json!({}));
            }
        }
        _ => match id.strip_prefix("preset:") {
            Some(p) => {
                let _ = h.select_preset(p);
            }
            None => return false,
        },
    }
    true
}

/// Puts a fresh menu and tooltip on the tray (from any thread).
pub fn refresh(app: &AppHandle, s: TrayState) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = a.tray_by_id("tray") {
            if let Ok(menu) = build(&a, &s) {
                let _ = tray.set_menu(Some(menu));
            }
            let _ = tray.set_tooltip(Some(tooltip(&s)));
        }
    });
}
