#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod browser;
mod changelog;
mod ext_api;
mod remote;
mod tray;
mod update;

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ditto_host::{DataDir, Host};
use ditto_strings::tr;
use serde_json::Value;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

struct AppState {
    host: Arc<Mutex<Host>>,
}

#[tauri::command]
fn call(state: State<'_, AppState>, method: String, args: Option<Value>) -> Result<Value, String> {
    let mut host = state.host.lock().map_err(|_| "host lock poisoned".to_string())?;
    api::dispatch(&mut host, &method, args.unwrap_or(Value::Null)).map_err(|e| format!("{e:#}"))
}

/// Native open/save dialog, run off the host lock so audio housekeeping keeps going.
#[tauri::command]
async fn pick_path(save: Option<bool>, name: Option<String>, filter_name: Option<String>, filter_ext: Option<Vec<String>>, folder: Option<bool>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut d = rfd::FileDialog::new();
        if let (Some(n), Some(ext)) = (&filter_name, &filter_ext) {
            let exts: Vec<&str> = ext.iter().map(|s| s.as_str()).collect();
            d = d.add_filter(n, &exts);
        }
        if let Some(n) = &name {
            d = d.set_file_name(n);
        }
        let p = if folder == Some(true) {
            d.pick_folder()
        } else if save == Some(true) {
            d.save_file()
        } else {
            d.pick_file()
        };
        p.map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| ".".into())
}

fn build_host() -> anyhow::Result<Host> {
    let data = DataDir::resolve(&exe_dir())?;
    let mut host = Host::new(data)?;
    ditto_modules::register_all(&mut host);
    Ok(host)
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Shows the always-on-top popup (quick search, naming a fresh recording).
/// It is created on first use and then kept hidden between uses.
fn open_overlay(app: &AppHandle, payload: Value) {
    if let Some(w) = app.get_webview_window("overlay") {
        let _ = w.emit("overlay:show", payload);
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let hash = urlencode(&payload.to_string());
    let url = WebviewUrl::App(format!("overlay.html#{hash}").into());
    let built = WebviewWindowBuilder::new(app, "overlay", url)
        .title(tr!("overlay.window_title"))
        .inner_size(620.0, 440.0)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .center()
        .background_color(tauri::window::Color(27, 26, 22, 255))
        .focused(true)
        .build();
    if let Err(e) = built {
        eprintln!("overlay: {e}");
    }
}

fn urlencode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--call") {
        // Dev helper: `ditto --call <method> [json args]` runs one API call
        // without audio or a window and prints the result.
        let mut host = build_host().expect("host");
        let method = args.get(i + 1).cloned().unwrap_or_default();
        let a: Value = args.get(i + 2).map(|s| serde_json::from_str(s).expect("args must be JSON")).unwrap_or(Value::Null);
        match api::dispatch(&mut host, &method, a) {
            Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
            Err(e) => {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        }
        for (name, payload) in host.take_events() {
            eprintln!("event {name}: {payload}");
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--script") {
        // Dev helper: runs a JSON list of steps with audio on and no window:
        // [["method", {args}, wait_ms], ...]. Prints results and events.
        let path = args.get(i + 1).expect("--script needs a file");
        let steps: Vec<(String, Value, u64)> = serde_json::from_str(&std::fs::read_to_string(path).expect("read script")).expect("script JSON");
        let mut host = build_host().expect("host");
        if let Err(e) = host.restart_engine() {
            eprintln!("audio: {e:#}");
        }
        for (method, a, wait) in steps {
            match api::dispatch(&mut host, &method, a) {
                Ok(v) => println!("{method} -> {}", serde_json::to_string(&v).unwrap()),
                Err(e) => println!("{method} -> error: {e:#}"),
            }
            let until = Instant::now() + Duration::from_millis(wait);
            while Instant::now() < until {
                host.tick();
                for (name, payload) in host.take_events() {
                    if !name.ends_with(":status") && !name.ends_with(":state") && !name.ends_with(":rec_level") {
                        println!("  event {name}: {payload}");
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        host.stop_engine();
        return;
    }
    if args.iter().any(|a| a == "--dump-state") {
        // Dev helper: prints the UI state as JSON (used for the browser mock).
        let host = build_host().expect("host");
        println!("{}", serde_json::to_string_pretty(&host.snapshot()).unwrap());
        return;
    }

    // After an update: wait for the old copy to exit and tidy up after it.
    update::after_start(&args);

    let mut host = match build_host() {
        Ok(h) => h,
        Err(e) => {
            // There's no console in a release build, so say why in a box.
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Ditto")
                .set_description(tr!("app.startup_failed", error = format!("{e:#}")))
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
            std::process::exit(1);
        }
    };
    if let Err(e) = host.restart_engine() {
        eprintln!("audio: {e:#}");
    }
    let webview_dir = host.data.path("webview");
    let browser_profile = host.data.path(browser::PROFILE);
    let browser_extensions = host.data.path("browser-extensions");
    browser::wipe_if_asked(&host, &browser_profile);
    let start_hidden = host.settings.start_minimized || args.iter().any(|a| a == "--minimized");
    let host = Arc::new(Mutex::new(host));

    tauri::Builder::default()
        // Only one Ditto at a time: a second launch shows the running one
        // instead (two would fight over the mic, the cable and the remote's port).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .manage(AppState { host: host.clone() })
        .manage(browser::BrowserState { host: host.clone(), profile: browser_profile, extensions: browser_extensions })
        .invoke_handler(tauri::generate_handler![
            call,
            pick_path,
            browser::browser_show,
            browser::browser_hide,
            browser::browser_go,
            browser::browser_nav,
            browser::browser_url,
            browser::browser_wipe,
            browser::open_external
        ])
        .register_uri_scheme_protocol("dext", {
            let host = host.clone();
            move |_ctx, req| {
                let path = req.uri().path().to_string();
                let (status, mime, csp, body) = match host.lock() {
                    Ok(h) => ext_api::serve(&h, &path),
                    Err(_) => (500, "text/plain", String::new(), b"busy".to_vec()),
                };
                tauri::http::Response::builder()
                    .status(status)
                    .header("Content-Type", mime)
                    .header("Content-Security-Policy", csp)
                    .header("X-Content-Type-Options", "nosniff")
                    .header("Cache-Control", "no-store")
                    .body(body)
                    .unwrap()
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();

            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Ditto")
                .inner_size(1440.0, 900.0)
                .min_inner_size(960.0, 640.0)
                .background_color(tauri::window::Color(18, 17, 14, 255))
                .data_directory(webview_dir.clone())
                .visible(!start_hidden)
                .build()?;

            // Tray: closing the window keeps Ditto running here.
            let tray_state = tray::state(&host.lock().unwrap());
            let menu = tray::build(app.handle(), &tray_state)?;
            let tray_host = host.clone();
            TrayIconBuilder::with_id("tray")
                .icon(app.default_window_icon().cloned().expect("icon"))
                .tooltip(tray::tooltip(&tray_state))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, e| match e.id().as_ref() {
                    "show" => show_main(app),
                    "quit" => {
                        if let Ok(mut h) = tray_host.lock() {
                            h.stop_engine();
                        }
                        app.exit(0);
                    }
                    id => {
                        tray::on_menu(&tray_host, id);
                    }
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;

            update::start(app.handle().clone(), host.clone());

            // Remote control (Stream Deck, phone); restarted when its settings change.
            let mut remote_server = remote::start(&host);
            let remote_host = host.clone();

            // Host thread: hotkeys, module ticks, events and meters for the UI.
            let (tx, rx) = channel();
            host.lock().unwrap().start_hotkeys(tx);
            let loop_host = host.clone();
            std::thread::Builder::new().name("ditto-host".into()).spawn(move || {
                let tick = Duration::from_millis(50);
                let mut next = Instant::now() + tick;
                let mut shown_tray = tray_state;
                let mut tray_check = Instant::now();
                loop {
                    let wait = next.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(wait) {
                        Ok(ev) => {
                            if let Ok(mut h) = loop_host.lock() {
                                h.on_hotkey(ev);
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    let (events, meters, tray_now) = {
                        let Ok(mut h) = loop_host.lock() else { break };
                        if Instant::now() >= next {
                            h.tick();
                        }
                        let events = h.take_events();
                        // Keep the tray menu's ticks in step: after any event, and once a second.
                        let check = !events.is_empty() || tray_check.elapsed() >= Duration::from_secs(1);
                        (events, h.meters(), check.then(|| tray::state(&h)))
                    };
                    if let Some(now) = tray_now {
                        tray_check = Instant::now();
                        if now != shown_tray {
                            shown_tray = now.clone();
                            tray::refresh(&handle, now);
                        }
                    }
                    for (name, payload) in events {
                        if name == "overlay:open" {
                            open_overlay(&handle, payload);
                            continue;
                        }
                        if name == "browser:open" {
                            browser::open(&handle, &payload);
                            continue;
                        }
                        if name == "browser:restart" {
                            browser::sync_extensions(&handle);
                            continue;
                        }
                        if name == "browser:control" {
                            browser::media_control(&handle, &payload);
                            continue;
                        }
                        if name == "remote:restart" {
                            drop(remote_server.take()); // frees the port first
                            remote_server = remote::start(&remote_host);
                            let _ = handle.emit("remote:status", serde_json::json!({ "running": remote_server.is_some() }));
                            continue;
                        }
                        let _ = handle.emit(&name, payload);
                    }
                    if Instant::now() >= next {
                        let _ = handle.emit("meters", &meters);
                        next += tick;
                        if next < Instant::now() {
                            next = Instant::now() + tick;
                        }
                    }
                }
            })?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                let _ = window.emit("files:dropped", serde_json::json!({ "paths": paths }));
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" || window.label() == "overlay" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Ditto");
}
