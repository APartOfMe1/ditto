//! What extension modules may call, checked against the permissions the user
//! approved. Module pages run in a sandboxed frame; every request comes
//! through `ext_call` with the extension id the UI saw the message come from.

use anyhow::{anyhow, bail, Result};
use ditto_host::extensions::{describe_permission, Kind, PERMISSIONS};
use ditto_host::Host;
use serde_json::{json, Value};
use ditto_strings::tr;

const STORAGE_LIMIT: usize = 5 * 1024 * 1024;

fn s(args: &Value, k: &str) -> Result<String> {
    args.get(k).and_then(|v| v.as_str()).map(String::from).ok_or_else(|| anyhow!(tr!("extensions.argument_key_is_required", key = k)))
}

fn need(host: &Host, ext: &str, perm: &str) -> Result<()> {
    if host.extensions.allowed(ext, perm) {
        Ok(())
    } else {
        bail!(tr!("extensions.this_extension_doesnt_have_perm", perm = perm, value = describe_permission(perm)))
    }
}

pub fn list(host: &Host) -> Value {
    let errors = &host.load_errors;
    json!({
        "extensions": host.extensions.list.iter().map(|x| {
            let mut v = serde_json::to_value(x).unwrap_or(Value::Null);
            v["permission_text"] = json!(x.manifest.permissions.iter().map(|p| json!({ "id": p, "text": describe_permission(p) })).collect::<Vec<_>>());
            v["active"] = json!(x.active());
            v
        }).collect::<Vec<_>>(),
        "builder": host.composites,
        "errors": errors,
        "permissions": PERMISSIONS.iter().map(|k| json!({ "id": k, "text": describe_permission(k) })).collect::<Vec<_>>(),
        "folder": host.extensions.root.to_string_lossy(),
    })
}

fn storage_path(host: &Host, ext: &str) -> std::path::PathBuf {
    host.data.path("ext-data").join(format!("{ext}.json"))
}

pub fn call(host: &mut Host, ext: &str, method: &str, args: Value) -> Result<Value> {
    let x = host.extensions.get(ext).filter(|x| x.active() && x.manifest.kind == Kind::Module).ok_or_else(|| anyhow!(tr!("extensions.extension_ext_is_not_active", ext = ext)))?;
    let name = x.manifest.name.clone();
    Ok(match method {
        // ---------------------------------------------- always allowed
        "state" => {
            let snap = host.snapshot();
            json!({
                "presets": snap.presets.iter().map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(),
                "active_preset": snap.active_preset,
                "bypass": snap.bypass,
                "muted": snap.muted,
            })
        }
        "toast" => {
            let msg = s(&args, "message")?;
            let msg: String = msg.chars().take(200).collect();
            host.module_toast(&format!("{name}: {msg}"));
            Value::Null
        }
        "storage.get" => {
            let all: Value = std::fs::read_to_string(storage_path(host, ext)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
            match args.get("key").and_then(|k| k.as_str()) {
                Some(k) => all.get(k).cloned().unwrap_or(Value::Null),
                None => all,
            }
        }
        "storage.set" => {
            let key = s(&args, "key")?;
            let p = storage_path(host, ext);
            let mut all: Value = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
            all[&key] = args.get("value").cloned().unwrap_or(Value::Null);
            let text = serde_json::to_string(&all)?;
            if text.len() > STORAGE_LIMIT {
                bail!(tr!("extensions.storage_is_limited_to_5"));
            }
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(p, text)?;
            Value::Null
        }

        // ---------------------------------------------- voice
        "voice.select_preset" => {
            need(host, ext, "voice")?;
            json!({ "missing": host.select_preset(&s(&args, "id")?)? })
        }
        "voice.next_preset" => {
            need(host, ext, "voice")?;
            host.run_action("voice.next_preset", true);
            Value::Null
        }
        "voice.set_bypass" => {
            need(host, ext, "voice")?;
            host.set_bypass(args.get("on").and_then(|v| v.as_bool()).unwrap_or(false));
            host.notify_changed();
            Value::Null
        }
        "voice.set_muted" => {
            need(host, ext, "voice")?;
            host.set_muted(args.get("on").and_then(|v| v.as_bool()).unwrap_or(false));
            Value::Null
        }

        // ---------------------------------------------- modules
        m if m.starts_with("library.") => {
            let cmd = &m["library.".len()..];
            let read = ["list", "facets", "get", "sentence", "play", "preview", "stop", "seek", "now_playing", "play_sequence", "status", "collections", "pads"];
            let write = ["update", "delete", "delete_take", "record_start", "record_stop", "record_cancel", "clip_that", "save_sequence", "collection_create", "collection_rename", "collection_delete", "collection_add", "collection_remove", "set_pad"];
            if read.contains(&cmd) {
                need(host, ext, "library")?;
            } else if write.contains(&cmd) {
                need(host, ext, "library.write")?;
            } else {
                bail!(tr!("extensions.library_cmd_is_not_available", cmd = cmd));
            }
            host.module_call("library", cmd, args)?
        }
        m if m.starts_with("vocoder.") => {
            let cmd = &m["vocoder.".len()..];
            need(host, ext, "vocoder")?;
            // Nothing that reads files from disk, deletes or renames songs.
            if ["import", "import_paths", "delete", "rename", "attach_midi"].contains(&cmd) {
                bail!(tr!("extensions.vocoder_cmd_is_not_available", cmd = cmd));
            }
            host.module_call("vocoder", cmd, args)?
        }
        "timewarp.hold" => {
            need(host, ext, "timewarp")?;
            let slot = s(&args, "slot")?;
            let pressed = args.get("pressed").and_then(|v| v.as_bool()).unwrap_or(true);
            host.run_action(&format!("timewarp.hold.{slot}"), pressed);
            Value::Null
        }
        m if m.starts_with("timewarp.") => {
            let cmd = &m["timewarp.".len()..];
            need(host, ext, "timewarp")?;
            if !["settings", "status", "replay", "stop"].contains(&cmd) {
                bail!(tr!("extensions.timewarp_cmd_is_not_available", cmd = cmd));
            }
            host.module_call("timewarp", cmd, args)?
        }
        other => bail!(tr!("extensions.unknown_method_other", other = other)),
    })
}

/// Served to extension frames at `/_ditto/sdk.js` and `/_ditto/sdk.css`.
pub const SDK_JS: &str = include_str!("../ui/ext-sdk/sdk.js");
pub const SDK_CSS: &str = include_str!("../ui/ext-sdk/sdk.css");

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Answers `dext://localhost/<ext-id>/<file>` (http://dext.localhost on Windows).
/// Returns (status, content type, CSP, body).
pub fn serve(host: &Host, path: &str) -> (u16, &'static str, String, Vec<u8>) {
    let path = percent_decode(path.trim_start_matches('/'));
    let base_csp = |net: bool| {
        let origin = "http://dext.localhost dext://localhost";
        format!(
            "default-src 'self' {origin}; script-src 'self' 'unsafe-inline' {origin}; style-src 'self' 'unsafe-inline' {origin}; img-src 'self' data: blob: {origin}; media-src 'self' data: blob: {origin}; font-src 'self' data: {origin}; connect-src {}; frame-src 'none'; form-action 'none'",
            if net { "*" } else { "'none'" }
        )
    };
    if let Some(rest) = path.strip_prefix("_ditto/") {
        return match rest {
            "sdk.js" => (200, "text/javascript; charset=utf-8", base_csp(false), SDK_JS.as_bytes().to_vec()),
            "sdk.css" => (200, "text/css; charset=utf-8", base_csp(false), SDK_CSS.as_bytes().to_vec()),
            "fonts/Barlow-400.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/Barlow-400.woff2").to_vec()),
            "fonts/Barlow-500.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/Barlow-500.woff2").to_vec()),
            "fonts/Barlow-600.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/Barlow-600.woff2").to_vec()),
            "fonts/Barlow-700.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/Barlow-700.woff2").to_vec()),
            "fonts/BarlowSemiCondensed-600.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/BarlowSemiCondensed-600.woff2").to_vec()),
            "fonts/BarlowSemiCondensed-700.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/BarlowSemiCondensed-700.woff2").to_vec()),
            "fonts/AzeretMono.woff2" => (200, "font/woff2", base_csp(false), include_bytes!("../ui/fonts/AzeretMono.woff2").to_vec()),
            _ => (404, "text/plain", base_csp(false), b"not found".to_vec()),
        };
    }
    let (ext, rel) = path.split_once('/').unwrap_or((path.as_str(), ""));
    let net = host.extensions.allowed(ext, "network");
    match host.extensions.module_file(ext, rel) {
        Some(p) => match std::fs::read(&p) {
            Ok(bytes) => (200, mime(&p.to_string_lossy()), base_csp(net), bytes),
            Err(_) => (404, "text/plain", base_csp(false), b"not found".to_vec()),
        },
        None => (404, "text/plain", base_csp(false), b"not found".to_vec()),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).split(['?', '#']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ditto_host::DataDir;

    #[test]
    fn serves_module_files_with_a_locked_down_csp() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Host::new(DataDir::at(dir.path().to_path_buf()).unwrap()).unwrap();
        let id = host.extensions.create_template(Kind::Module, "Frame Test").unwrap();
        let (st, mime, csp, body) = serve(&host, &format!("/{id}/"));
        assert_eq!(st, 200);
        assert!(mime.starts_with("text/html"));
        assert!(csp.contains("connect-src 'none'"));
        assert!(String::from_utf8_lossy(&body).contains("/_ditto/sdk.js"));
        assert_eq!(serve(&host, &format!("/{id}/main.js")).0, 200);
        assert_eq!(serve(&host, "/_ditto/sdk.js").0, 200);
        assert_eq!(serve(&host, &format!("/{id}/../state.json")).0, 404);
        assert_eq!(serve(&host, &format!("/{id}/%2e%2e/state.json")).0, 404);
        assert_eq!(serve(&host, "/nope/index.html").0, 404);
        // Turned off: nothing is served.
        host.extensions.set_enabled(&id, false);
        assert_eq!(serve(&host, &format!("/{id}/")).0, 404);
        // Permissions are enforced on calls.
        host.extensions.set_enabled(&id, true);
        assert!(call(&mut host, &id, "library.list", Value::Null).is_err());
        assert!(call(&mut host, &id, "state", Value::Null).is_ok());
        assert!(call(&mut host, "missing", "state", Value::Null).is_err());
    }

    #[test]
    fn modules_cannot_reach_files_through_the_vocoder() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Host::new(DataDir::at(dir.path().to_path_buf()).unwrap()).unwrap();
        let id = host.extensions.create_template(Kind::Module, "Vocoder Test").unwrap();
        // Grant the vocoder permission, as if the user had approved it.
        let mf = host.extensions.root.join(&id).join("manifest.json");
        let mut m: Value = serde_json::from_str(&std::fs::read_to_string(&mf).unwrap()).unwrap();
        m["permissions"] = json!(["vocoder"]);
        std::fs::write(&mf, m.to_string()).unwrap();
        host.extensions.scan();
        host.extensions.approve(&id).unwrap();
        for cmd in ["import_paths", "attach_midi", "delete", "rename"] {
            let e = call(&mut host, &id, &format!("vocoder.{cmd}"), json!({ "paths": ["C:/Windows/win.ini"], "path": "C:/x.mid", "id": "x" })).unwrap_err();
            assert!(e.to_string().contains(cmd), "{cmd}: {e}");
        }
    }
}
