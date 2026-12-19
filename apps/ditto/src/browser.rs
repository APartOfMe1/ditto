//! The Media page's built-in browser: a WebView2 panel inside the main window.
//!
//! Safety rules (Jordan's list):
//! - Its own profile folder, `browser-profile-PRIVATE`, which data-folder
//!   moves skip. "Sign out and wipe" deletes it.
//! - No Tauri access: its label isn't in any capability, so pages can't call
//!   Ditto's commands. Pages talk to Ditto only through one WebView2 message
//!   ("ditto-media:{...}") that reports what's playing.
//! - Every web permission (mic, camera, location, notifications, ...) is
//!   denied, downloads are blocked, only http/https loads, pop-ups open in
//!   the same panel, and dev tools are off.
//!
//! Its sound is captured from its own process tree (a separate WebView2
//! browser process, because of the separate profile) into the App audio bus.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ditto_host::Host;
use serde_json::{json, Value};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, Webview, WebviewBuilder, WebviewUrl};

pub const LABEL: &str = "media-browser";
pub const PROFILE: &str = "browser-profile-PRIVATE";
const SCRIPT: &str = include_str!("browser_media.js");

pub struct BrowserState {
    pub host: Arc<Mutex<Host>>,
    pub profile: PathBuf,
    pub extensions: PathBuf,
}

/// Only web pages: `example.com` becomes `https://example.com`.
pub fn clean_url(s: &str) -> Option<Url> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let with_scheme = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = Url::parse(&with_scheme).ok()?;
    matches!(u.scheme(), "http" | "https").then_some(u)
}

/// What the address bar opens: a web address as typed, or a Google search
/// for anything that doesn't look like one.
pub fn address_or_search(s: &str) -> Option<Url> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let looks_like_address = s.contains("://") || (!s.contains(char::is_whitespace) && (host.contains('.') || host.starts_with("localhost")));
    if looks_like_address {
        return clean_url(s);
    }
    let mut u = Url::parse("https://www.google.com/search").expect("url");
    u.query_pairs_mut().append_pair("q", s);
    Some(u)
}

fn module(host: &Arc<Mutex<Host>>, cmd: &str, args: Value) {
    if let Ok(mut h) = host.lock() {
        let _ = h.module_call("media", cmd, args);
    }
}

/// The browser panel, created hidden the first time it's needed.
pub fn ensure(app: &AppHandle) -> tauri::Result<Webview> {
    if let Some(w) = app.get_webview(LABEL) {
        return Ok(w);
    }
    let state = app.state::<BrowserState>();
    let window = app.get_window("main").ok_or(tauri::Error::WindowNotFound)?;
    let host = state.host.clone();
    let nav_app = app.clone();
    let title_app = app.clone();
    let load_app = app.clone();
    let mut b = WebviewBuilder::new(LABEL, WebviewUrl::External(Url::parse("about:blank").expect("url")))
        .data_directory(state.profile.clone())
        .initialization_script(SCRIPT)
        .devtools(false)
        .on_navigation(|url| matches!(url.scheme(), "http" | "https" | "about"))
        .on_download(|_, e| !matches!(e, DownloadEvent::Requested { .. }))
        .on_new_window(move |url, _| {
            // Pop-ups and target=_blank links open in the panel itself.
            if matches!(url.scheme(), "http" | "https") {
                if let Some(w) = nav_app.get_webview(LABEL) {
                    let _ = w.navigate(url);
                }
            }
            NewWindowResponse::Deny
        })
        .on_document_title_changed(move |w, title| {
            let url = w.url().map(|u| u.to_string()).unwrap_or_default();
            let _ = title_app.emit("browser:page", json!({ "url": url, "title": title }));
        })
        .on_page_load(move |_, p| {
            if p.event() == PageLoadEvent::Finished {
                let _ = load_app.emit("browser:page", json!({ "url": p.url().to_string() }));
            }
        });
    // Extensions are always allowed so the browser's options never change:
    // WebView2 refuses a second start on the same profile with different
    // options while the first browser process is still closing. The ad
    // blocker is then added or removed in place (sync_extensions).
    b = b.browser_extensions_enabled(true);
    let w = window.add_child(b, LogicalPosition::new(0.0, 0.0), LogicalSize::new(1.0, 1.0))?;
    let _ = w.hide();
    hook(&w, app.clone(), host);
    sync(&w, wanted_extensions(&state.extensions));
    Ok(w)
}

/// Extension folders the browser should have: those with a manifest (a
/// half-finished download is left out), or none while ad blocking is off.
pub fn wanted_extensions(dir: &Path) -> Vec<PathBuf> {
    if dir.join("off").exists() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("manifest.json").is_file()).collect()
}

#[cfg(test)]
mod ext_tests {
    #[test]
    fn needs_a_manifest_and_not_off() {
        let d = tempfile::tempdir().unwrap();
        assert!(super::wanted_extensions(d.path()).is_empty());
        std::fs::create_dir_all(d.path().join("ubol.part")).unwrap();
        assert!(super::wanted_extensions(d.path()).is_empty());
        std::fs::create_dir_all(d.path().join("ubol")).unwrap();
        std::fs::write(d.path().join("ubol/manifest.json"), "{}").unwrap();
        assert_eq!(super::wanted_extensions(d.path()), vec![d.path().join("ubol")]);
        std::fs::write(d.path().join("off"), "").unwrap();
        assert!(super::wanted_extensions(d.path()).is_empty());
    }
}

/// Brings the panel's extensions in line with the setting, then reloads the
/// page so the change shows.
#[cfg(windows)]
fn sync(w: &Webview, want: Vec<PathBuf>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{BrowserExtensionRemoveCompletedHandler, ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler};
    use windows::core::{Interface, HSTRING};

    let _ = w.with_webview(move |pw| unsafe {
        let Ok(core) = pw.controller().CoreWebView2() else { return };
        let Ok(profile) = core.cast::<ICoreWebView2_13>().and_then(|c| c.Profile()).and_then(|p| p.cast::<ICoreWebView2Profile7>()) else { return };
        let adder = profile.clone();
        let _ = profile.GetBrowserExtensions(&ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |r, list| {
            r?;
            let mut have = Vec::new();
            if let Some(l) = list {
                let mut n = 0u32;
                l.Count(&mut n)?;
                for i in 0..n {
                    have.push(l.GetValueAtIndex(i)?);
                }
            }
            let reload = core.clone();
            let done = move || {
                let _ = reload.Reload();
            };
            if want.is_empty() {
                if have.is_empty() {
                    return Ok(());
                }
                for e in have {
                    let _ = e.Remove(&BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(()))));
                }
                done();
            } else if have.is_empty() {
                let n = want.len();
                let left = std::rc::Rc::new(std::cell::Cell::new(n));
                for d in want {
                    let left = left.clone();
                    let done = done.clone();
                    let _ = adder.AddBrowserExtension(
                        &HSTRING::from(d.as_path()),
                        &ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |_, _| {
                            left.set(left.get() - 1);
                            if left.get() == 0 {
                                done();
                            }
                            Ok(())
                        })),
                    );
                }
            }
            Ok(())
        })));
    });
}

#[cfg(not(windows))]
fn sync(_w: &Webview, _want: Vec<PathBuf>) {}

/// Applies the ad blocker setting to the open panel (after it's turned on,
/// off, or finishes downloading).
pub fn sync_extensions(app: &AppHandle) {
    if let Some(w) = app.get_webview(LABEL) {
        sync(&w, wanted_extensions(&app.state::<BrowserState>().extensions));
    }
}

#[cfg(windows)]
fn hook(w: &Webview, app: AppHandle, host: Arc<Mutex<Host>>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{take_pwstr, NavigationCompletedEventHandler, PermissionRequestedEventHandler, WebMessageReceivedEventHandler};
    use windows::core::{BOOL, PWSTR};

    let _ = w.with_webview(move |pw| unsafe {
        let Ok(core) = pw.controller().CoreWebView2() else { return };
        let mut token = Default::default();
        if let Ok(settings) = core.Settings() {
            let _ = settings.SetAreDevToolsEnabled(false);
            let _ = settings.SetAreHostObjectsAllowed(false);
            let _ = settings.SetIsStatusBarEnabled(false);
        }
        // Every permission request is refused.
        let _ = core.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        );
        // The page's reports. Anything not prefixed is someone else's.
        let msg_host = host.clone();
        let msg_app = app.clone();
        let _ = core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut p = PWSTR::null();
                if args.TryGetWebMessageAsString(&mut p).is_err() {
                    return Ok(());
                }
                let s = take_pwstr(p);
                let Some(body) = s.strip_prefix("ditto-media:") else { return Ok(()) };
                if body.len() > 8192 {
                    return Ok(());
                }
                if let Ok(v) = serde_json::from_str::<Value>(body) {
                    match v.get("k").and_then(Value::as_str) {
                        Some("media") => module(&msg_host, "web_report", v),
                        Some("blocked") => {
                            let _ = msg_app.emit("browser:blocked", v);
                        }
                        _ => {}
                    }
                }
                Ok(())
            })),
            &mut token,
        );
        // A page that failed to load: offer your own browser.
        let nav_app = app.clone();
        let _ = core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                let Some(args) = args else { return Ok(()) };
                let mut ok = BOOL::default();
                args.IsSuccess(&mut ok)?;
                if !ok.as_bool() {
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    args.WebErrorStatus(&mut status)?;
                    // Cancelled navigations (a newer one started) aren't failures.
                    if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                        let mut uri = PWSTR::null();
                        if let Some(s) = sender {
                            let _ = s.Source(&mut uri);
                        }
                        let _ = nav_app.emit("browser:blocked", json!({ "reason": "nav", "code": status.0, "url": take_pwstr(uri) }));
                    }
                }
                Ok(())
            })),
            &mut token,
        );
        // The browser's process id, so the Media module can capture its sound.
        let mut pid = 0u32;
        if core.BrowserProcessId(&mut pid).is_ok() && pid != 0 {
            module(&host, "web_pid", json!({ "pid": pid }));
        }
    });
}

#[cfg(not(windows))]
fn hook(_w: &Webview, _app: AppHandle, _host: Arc<Mutex<Host>>) {}

fn get(app: &AppHandle) -> Result<Webview, String> {
    ensure(app).map_err(|e| e.to_string())
}

// The commands that can create the panel are async: Tauri runs sync commands
// on the UI thread, and building a webview there deadlocks on Windows.
#[tauri::command]
pub async fn browser_show(app: AppHandle, x: f64, y: f64, w: f64, h: f64) -> Result<(), String> {
    let wv = get(&app)?;
    wv.set_position(LogicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    wv.set_size(LogicalSize::new(w.max(1.0), h.max(1.0))).map_err(|e| e.to_string())?;
    wv.show().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn browser_hide(app: AppHandle) {
    if let Some(w) = app.get_webview(LABEL) {
        let _ = w.hide();
    }
}

#[tauri::command]
pub async fn browser_go(app: AppHandle, url: String) -> Result<String, String> {
    let u = address_or_search(&url).ok_or_else(|| ditto_strings::tr!("media.thats_not_a_web_address"))?;
    get(&app)?.navigate(u.clone()).map_err(|e| e.to_string())?;
    Ok(u.to_string())
}

#[tauri::command]
pub async fn browser_nav(app: AppHandle, op: String) -> Result<(), String> {
    let w = get(&app)?;
    match op.as_str() {
        "back" => w.eval("history.back()"),
        "forward" => w.eval("history.forward()"),
        "reload" => w.reload(),
        "pause" => w.eval("window.__dittoMedia && window.__dittoMedia.pause()"),
        _ => Ok(()),
    }
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn browser_url(app: AppHandle) -> Option<String> {
    app.get_webview(LABEL).and_then(|w| w.url().ok()).map(|u| u.to_string())
}

/// Plays, pauses or seeks what the page is playing.
pub fn media_control(app: &AppHandle, payload: &Value) {
    let Some(w) = app.get_webview(LABEL) else { return };
    let js = match payload.get("op").and_then(Value::as_str) {
        Some("play") => "window.__dittoMedia && window.__dittoMedia.play()".to_string(),
        Some("pause") => "window.__dittoMedia && window.__dittoMedia.pause()".to_string(),
        Some("seek") => {
            let t = payload.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            format!("window.__dittoMedia && window.__dittoMedia.seek({t})")
        }
        _ => return,
    };
    let _ = w.eval(js);
}

/// Opens a page in the panel (from the queue, a hotkey, or auto-advance).
pub fn open(app: &AppHandle, payload: &Value) {
    let Some(u) = payload.get("url").and_then(Value::as_str).and_then(clean_url) else { return };
    if let Ok(w) = ensure(app) {
        let _ = w.navigate(u);
    }
    let _ = app.emit("browser:opened", payload.clone());
}


/// Closes the panel and deletes its profile: every sign-in and cookie.
#[tauri::command]
pub async fn browser_wipe(app: AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview(LABEL) {
        let _ = w.clear_all_browsing_data();
        let _ = w.close();
    }
    let state = app.state::<BrowserState>();
    // The wipe takes the ad blocker out of the profile too, so show it as off.
    // (Turning it back on adds it again; the files stay.)
    let _ = std::fs::create_dir_all(&state.extensions);
    let _ = std::fs::write(state.extensions.join("off"), b"");
    let dir = state.profile.clone();
    // WebView2 lets go of its files a moment after closing.
    std::thread::spawn(move || {
        for _ in 0..40 {
            if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
    Ok(())
}

/// Wipes the profile at startup if the user asked to be signed out each time.
pub fn wipe_if_asked(host: &Host, profile: &Path) {
    if host.settings.modules.get("media").and_then(|s| s.get("forget_signins")).and_then(Value::as_bool) == Some(true) {
        let _ = std::fs::remove_dir_all(profile);
    }
}

/// The program that opens web links, as `{ exe, name, path }`.
#[cfg(windows)]
fn default_browser() -> Option<Value> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::*;
    unsafe fn read(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<String> {
        let mut buf = vec![0u16; 2048];
        let mut len = (buf.len() * 2) as u32;
        let r = RegGetValueW(root, key, value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len));
        if r.is_err() {
            return None;
        }
        let n = (len as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..n]))
    }
    unsafe {
        let prog = read(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice"), w!("ProgId"))?;
        let key: Vec<u16> = format!("{prog}\\shell\\open\\command").encode_utf16().chain(Some(0)).collect();
        let cmd = read(HKEY_CLASSES_ROOT, PCWSTR(key.as_ptr()), PCWSTR::null())?;
        let path = exe_from_command(&cmd)?;
        let exe = Path::new(&path).file_name()?.to_string_lossy().into_owned();
        Some(json!({ "exe": exe, "path": path }))
    }
}

#[cfg(not(windows))]
fn default_browser() -> Option<Value> {
    None
}

/// `"C:\x\chrome.exe" --single-argument %1` -> `C:\x\chrome.exe`.
pub fn exe_from_command(cmd: &str) -> Option<String> {
    let cmd = cmd.trim();
    let p = if let Some(rest) = cmd.strip_prefix('"') { rest.split('"').next()? } else { cmd.split(".exe").next().map(|s| s.trim_end())? };
    let p = if p.to_ascii_lowercase().ends_with(".exe") { p.to_string() } else { format!("{p}.exe") };
    (!p.is_empty()).then_some(p)
}

#[cfg(windows)]
fn shell_open(url: &str) -> Result<(), String> {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
    if r.0 as isize <= 32 {
        return Err(ditto_strings::tr!("media.couldnt_open_your_browser"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn shell_open(_url: &str) -> Result<(), String> {
    Err(ditto_strings::tr!("media.couldnt_open_your_browser"))
}

/// Opens the page in the user's own browser and says which browser that is,
/// so the page can queue it for capture.
#[tauri::command]
pub fn open_external(url: String) -> Result<Value, String> {
    let u = clean_url(&url).ok_or_else(|| ditto_strings::tr!("media.thats_not_a_web_address"))?;
    shell_open(u.as_str())?;
    Ok(default_browser().unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_web_only() {
        assert_eq!(clean_url("example.com").unwrap().as_str(), "https://example.com/");
        assert!(clean_url("file:///C:/x").is_none());
        assert!(clean_url("javascript:alert(1)").is_none());
        assert!(clean_url("  ").is_none());
        assert_eq!(address_or_search("twitch.tv/xqc").unwrap().as_str(), "https://twitch.tv/xqc");
        assert_eq!(address_or_search("localhost:8080").unwrap().as_str(), "https://localhost:8080/");
        assert_eq!(address_or_search("lofi beats").unwrap().as_str(), "https://www.google.com/search?q=lofi+beats");
        assert_eq!(address_or_search("weather").unwrap().as_str(), "https://www.google.com/search?q=weather");
        assert!(address_or_search("file:///C:/x").is_none());
    }

    #[test]
    fn browser_exe_from_command() {
        assert_eq!(exe_from_command(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --single-argument %1"#).as_deref(), Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        assert_eq!(exe_from_command(r"C:\Firefox\firefox.exe -osint -url %1").as_deref(), Some(r"C:\Firefox\firefox.exe"));
    }
}
