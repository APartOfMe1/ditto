//! One entry point for the UI: `call(method, args)`. Keeping the API in a
//! single table makes it easy to expose (with permissions) to extensions.

use anyhow::{anyhow, Result};
use ditto_engine::BusState;
use ditto_host::settings::AudioSettings;
use std::path::Path;

/// Every English string in the UI, as a starting point for a wording file.

use ditto_host::composite::CompositeDef;
use ditto_host::extensions::{Extensions, Kind};
use ditto_host::{hotkeys, Host};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use ditto_strings::tr;

fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T> {
    let v = args.get(key).cloned().unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| anyhow!(tr!("app.argument_key_error", key = key, error = e)))
}

fn opt<T: DeserializeOwned>(args: &Value, key: &str) -> Option<T> {
    args.get(key).cloned().and_then(|v| serde_json::from_value(v).ok())
}

pub fn dispatch(host: &mut Host, method: &str, args: Value) -> Result<Value> {
    Ok(match method {
        "get_state" => serde_json::to_value(host.snapshot())?,
        "about" => json!({ "version": env!("CARGO_PKG_VERSION"), "data_dir": host.data.root().display().to_string(), "backend": host.backend() }),
        // Layout debugging: DITTO_DIAG=1 makes the UI report size changes here.
        "diag_enabled" => json!(std::env::var_os("DITTO_DIAG").is_some()),
        "diag" => {
            eprintln!("[diag] {}", args.get("msg").and_then(Value::as_str).unwrap_or_default());
            Value::Null
        }
        "get_meters" => serde_json::to_value(host.meters())?,
        "list_devices" => host.list_devices()?,
        "set_audio" => {
            let audio: AudioSettings = arg(&args, "audio")?;
            let r = host.set_audio(audio);
            json!({ "ok": r.is_ok(), "error": r.err().map(|e| format!("{e:#}")) })
        }
        "restart_audio" => {
            let r = host.restart_engine();
            json!({ "ok": r.is_ok(), "error": r.err().map(|e| format!("{e:#}")) })
        }

        "set_param" => json!(host.set_param(arg(&args, "uid")?, &arg::<String>(&args, "param")?, arg(&args, "value")?)?),
        "set_slot_enabled" => {
            host.set_slot_enabled(arg(&args, "uid")?, arg(&args, "enabled")?)?;
            Value::Null
        }
        "add_effect" => json!(host.add_effect(&arg::<String>(&args, "effect")?, opt(&args, "index"))?),
        "remove_effect" => {
            host.remove_effect(arg(&args, "uid")?)?;
            Value::Null
        }
        "move_effect" => {
            host.move_effect(arg(&args, "uid")?, arg(&args, "index")?)?;
            Value::Null
        }
        "set_bypass" => {
            host.set_bypass(arg(&args, "on")?);
            Value::Null
        }
        "set_muted" => {
            host.set_muted(arg(&args, "on")?);
            Value::Null
        }
        "set_silenced" => {
            host.set_silenced(arg(&args, "on")?);
            Value::Null
        }

        "select_preset" => json!({ "missing": host.select_preset(&arg::<String>(&args, "id")?)? }),
        "save_preset" => json!(host.save_preset(opt::<String>(&args, "name").as_deref())?),
        "update_preset" => {
            host.update_preset_meta(&arg::<String>(&args, "id")?, opt(&args, "name"), opt(&args, "favorite"), opt(&args, "tags"))?;
            Value::Null
        }
        "delete_preset" => {
            host.delete_preset(&arg::<String>(&args, "id")?)?;
            Value::Null
        }
        "import_preset" => json!(host.import_preset(&arg::<String>(&args, "text")?)?),
        "export_preset" => json!(host.export_preset(&arg::<String>(&args, "id")?)?),

        "set_bus" => {
            let state: BusState = arg(&args, "state")?;
            host.set_bus(&arg::<String>(&args, "id")?, state)?;
            Value::Null
        }

        "bind" => {
            host.bind(&arg::<String>(&args, "action")?, opt::<String>(&args, "chord").as_deref())?;
            Value::Null
        }
        "capture_hotkey" => {
            hotkeys::capture_next();
            Value::Null
        }
        "cancel_capture" => {
            hotkeys::cancel_capture();
            Value::Null
        }
        "run_action" => {
            host.run_action(&arg::<String>(&args, "action")?, opt(&args, "pressed").unwrap_or(true));
            Value::Null
        }

        "list_themes" => json!(host.list_themes()),
        "theme_css" => json!(host.theme_css(&arg::<String>(&args, "name")?)),
        "save_theme_css" => {
            host.save_theme_css(&arg::<String>(&args, "name")?, &arg::<String>(&args, "css")?)?;
            Value::Null
        }
        "set_theme" => {
            host.set_theme(&arg::<String>(&args, "name")?);
            Value::Null
        }

        "storage_usage" => json!(host.data.usage()),
        "relocate_data" => {
            host.relocate_data(&arg::<String>(&args, "path")?)?;
            json!(host.data.root().to_string_lossy())
        }
        "open_folder" => {
            let rel: Option<String> = opt(&args, "path");
            let p = match rel {
                Some(r) if !r.contains("..") => host.data.path(&r),
                _ => host.data.root().to_path_buf(),
            };
            let p = p.ancestors().find(|a| a.is_dir()).unwrap_or(host.data.root()).to_path_buf();
            std::process::Command::new("explorer.exe").arg(p).spawn()?;
            Value::Null
        }
        "set_tour_done" => {
            host.settings.tour_done = arg(&args, "done")?;
            host.save_settings();
            Value::Null
        }
        "open_url" => {
            // Only web links, opened in the default browser.
            let url: String = arg(&args, "url")?;
            if !url.starts_with("https://") {
                return Err(anyhow!(tr!("app.not_a_web_link")));
            }
            std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn()?;
            Value::Null
        }
        "set_player_position" => {
            let v: String = arg(&args, "value")?;
            host.settings.appearance.player_position = match v.as_str() { "page" | "sidebar" => v, _ => "strip".into() };
            host.save_settings();
            host.notify_changed();
            Value::Null
        }
        "set_ducking" => {
            // Any of enabled / depth_db / attack_ms / release_ms; the rest stay.
            let mut d = serde_json::to_value(host.settings.ducking)?;
            if let (Some(o), Some(a)) = (d.as_object_mut(), args.as_object()) {
                for (k, v) in a {
                    if o.contains_key(k) {
                        o.insert(k.clone(), v.clone());
                    }
                }
            }
            host.set_ducking(serde_json::from_value(d)?);
            serde_json::to_value(host.settings.ducking)?
        }
        // ---------------------------------------------- updates and changelog
        "changelog" => json!(crate::changelog::parse(crate::changelog::CHANGELOG)),
        "whats_new" => {
            use crate::changelog::{parse, whats_new, CHANGELOG, CURRENT};
            let notes = whats_new(&parse(CHANGELOG), host.settings.last_seen_version.as_deref(), host.settings.tour_done);
            if host.settings.last_seen_version.as_deref() != Some(CURRENT) {
                host.settings.last_seen_version = Some(CURRENT.into());
                host.save_settings();
            }
            json!(notes)
        }
        "update_status" => crate::update::status(),
        "update_check" => {
            crate::update::check_now();
            Value::Null
        }
        "update_install" => {
            crate::update::install();
            Value::Null
        }
        "update_skip" => {
            host.settings.skip_version = Some(arg(&args, "version")?);
            host.save_settings();
            crate::update::mark_skipped();
            Value::Null
        }
        "set_check_updates" => {
            host.settings.check_updates = arg(&args, "on")?;
            host.save_settings();
            Value::Null
        }
        "set_start_minimized" => {
            host.settings.start_minimized = arg(&args, "on")?;
            host.save_settings();
            Value::Null
        }

        // ---------------------------------------------- controllers
        "midi_status" => host.midi_status(),
        "set_controls" => {
            let c: ditto_host::settings::ControlSettings = arg(&args, "controls")?;
            let midi_changed = c.midi_input != host.settings.controls.midi_input;
            let remote_changed = (c.remote_enabled, c.remote_lan, c.remote_port, &c.remote_token) != (host.settings.controls.remote_enabled, host.settings.controls.remote_lan, host.settings.controls.remote_port, &host.settings.controls.remote_token);
            host.settings.controls = c;
            host.save_settings();
            if midi_changed {
                host.connect_midi();
            }
            if remote_changed {
                host.request_remote_restart();
            }
            host.midi_status()
        }
        "remote_info" => {
            let c = &host.settings.controls;
            let ip = if c.remote_lan { crate::remote::lan_ip().unwrap_or_else(|| "127.0.0.1".into()) } else { "127.0.0.1".into() };
            json!({ "url": format!("http://{ip}:{}/?token={}", c.remote_port, c.remote_token), "base": format!("http://{ip}:{}", c.remote_port), "token": c.remote_token, "status": crate::remote::status() })
        }
        "remote_new_token" => {
            // The server reads the token per request: no restart needed.
            host.settings.controls.remote_token = crate::remote::new_token();
            host.save_settings();
            json!(host.settings.controls.remote_token)
        }
        "midi_learn" => {
            host.midi_learn(arg(&args, "on")?);
            Value::Null
        }

        // ---------------------------------------------- extensions
        "ext_list" => crate::ext_api::list(host),
        "ext_call" => crate::ext_api::call(host, &arg::<String>(&args, "ext")?, &arg::<String>(&args, "method")?, args.get("args").cloned().unwrap_or(Value::Null))?,
        "ext_approve" => {
            host.extensions.approve(&arg::<String>(&args, "id")?)?;
            host.reload_effects();
            Value::Null
        }
        "ext_enable" => {
            host.extensions.set_enabled(&arg::<String>(&args, "id")?, arg(&args, "on")?);
            host.reload_effects();
            Value::Null
        }
        "ext_remove" => {
            host.extensions.remove(&arg::<String>(&args, "id")?)?;
            host.reload_effects();
            Value::Null
        }
        "ext_reload" => {
            host.reload_effects();
            Value::Null
        }
        "ext_template" => {
            let kind: Kind = arg(&args, "kind")?;
            let id = host.extensions.create_template(kind, &arg::<String>(&args, "name")?)?;
            host.reload_effects();
            json!(id)
        }
        "ext_pack_inspect" => json!(Extensions::inspect_pack(Path::new(&arg::<String>(&args, "path")?))?),
        "ext_pack_install" => {
            let (fx, pr) = (host.data.path("effects"), host.data.path("presets"));
            let info = host.extensions.install_pack(Path::new(&arg::<String>(&args, "path")?), &fx, &pr)?;
            host.reload_presets();
            host.reload_effects();
            json!(info)
        }
        "ext_pack_export" => {
            let ids: Vec<String> = opt(&args, "ids").unwrap_or_default();
            let effects: Vec<String> = opt(&args, "effects").unwrap_or_default();
            let files: Vec<_> = effects.iter().filter(|id| id.starts_with("user.") && !id.contains("..")).map(|id| host.data.path("effects").join(format!("{id}.json"))).collect();
            host.extensions.export_pack(&ids, &files, Path::new(&arg::<String>(&args, "path")?))?;
            Value::Null
        }
        "builder_save" => json!(host.save_composite(arg::<CompositeDef>(&args, "def")?)?),
        "builder_preview" => {
            host.preview_composite(arg::<CompositeDef>(&args, "def")?, opt(&args, "solo").unwrap_or(true))?;
            Value::Null
        }
        "builder_preview_stop" => {
            host.stop_preview();
            Value::Null
        }
        "builder_delete" => {
            host.delete_composite(&arg::<String>(&args, "id")?)?;
            Value::Null
        }

        "module" => host.module_call(&arg::<String>(&args, "module")?, &arg::<String>(&args, "cmd")?, args.get("args").cloned().unwrap_or(Value::Null))?,

        other => return Err(anyhow!(tr!("app.unknown_method_other", other = other))),
    })
}
