//! Updates from GitHub Releases. Ditto checks on its own (10 s after start,
//! then daily, unless turned off) but only downloads when asked. A portable
//! copy swaps its own exe; an installed copy runs the new installer silently.
//! Either way Ditto restarts into the new version.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use ditto_host::Host;
use ditto_strings::tr;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::changelog::{self, Release, CURRENT};

/// `DITTO_UPDATE_URL` replaces this (a local server, for testing).
const LATEST_URL: &str = "https://api.github.com/repos/APartOfMe1/ditto/releases/latest";

/// The installer's AppId (installer/ditto.iss); its uninstall entry says where it installed.
#[cfg(windows)]
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{B7E1C4D2-5A3F-4E8B-9C61-2D7F0A3E5B94}_is1";

/// What the UI shows. Sent as the `update:status` event on every change.
#[derive(Clone, Serialize)]
pub struct Status {
    /// idle | checking | up_to_date | available | downloading | installing | failed
    pub state: &'static str,
    pub current: &'static str,
    /// The newest version, once one is found.
    pub version: Option<String>,
    /// Changelog of every version newer than this one.
    pub notes: Vec<Release>,
    /// The release's GitHub page.
    pub page: Option<String>,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    /// The user chose "Skip this version" for `version`.
    pub skipped: bool,
    /// Installed with the installer (else portable).
    pub installed: bool,
}

#[derive(Clone)]
struct Found {
    version: String,
    asset_name: String,
    asset_url: String,
    sums_url: String,
}

struct Shared {
    status: Status,
    found: Option<Found>,
    app: Option<AppHandle>,
    host: Option<Arc<Mutex<Host>>>,
    last_check: Option<Instant>,
    busy: bool,
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(Shared {
            status: Status { state: "idle", current: CURRENT, version: None, notes: Vec::new(), page: None, done: 0, total: 0, error: None, skipped: false, installed: installed() },
            found: None,
            app: None,
            host: None,
            last_check: None,
            busy: false,
        })
    })
}

/// Changes the status and tells the UI. Takes only the update lock, never
/// the host's (the API calls in here with the host locked).
fn set(f: impl FnOnce(&mut Status)) {
    let Ok(mut s) = shared().lock() else { return };
    f(&mut s.status);
    if let Some(app) = &s.app {
        let _ = app.emit("update:status", &s.status);
    }
}

pub fn status() -> Value {
    shared().lock().map(|s| serde_json::to_value(&s.status).unwrap_or(Value::Null)).unwrap_or(Value::Null)
}

/// Reads (auto-check on, skipped version) from the settings.
fn prefs() -> (bool, Option<String>) {
    let host = shared().lock().ok().and_then(|s| s.host.clone());
    host.and_then(|h| h.lock().ok().map(|h| (h.settings.check_updates, h.settings.skip_version.clone()))).unwrap_or((false, None))
}

/// Starts the background checks. Called once the app is up.
pub fn start(app: AppHandle, host: Arc<Mutex<Host>>) {
    if let Ok(mut s) = shared().lock() {
        s.app = Some(app);
        s.host = Some(host);
    }
    let _ = std::thread::Builder::new().name("ditto-update".into()).spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        loop {
            let due = shared().lock().map(|s| s.last_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(24 * 3600))).unwrap_or(false);
            if due && prefs().0 {
                check(false);
            }
            std::thread::sleep(Duration::from_secs(600));
        }
    });
}

/// "Check now" in Settings: also shows a version the user skipped.
pub fn check_now() {
    std::thread::spawn(|| check(true));
}

fn begin() -> bool {
    shared().lock().map(|mut s| !std::mem::replace(&mut s.busy, true)).unwrap_or(false)
}

fn end() {
    if let Ok(mut s) = shared().lock() {
        s.busy = false;
    }
}

fn check(manual: bool) {
    if !begin() {
        return;
    }
    set(|s| {
        s.state = "checking";
        s.error = None;
    });
    let result = find();
    if let Ok(mut s) = shared().lock() {
        s.last_check = Some(Instant::now());
    }
    let skip = prefs().1;
    match result {
        Ok(None) => {
            if let Ok(mut s) = shared().lock() {
                s.found = None;
            }
            set(|s| {
                s.state = "up_to_date";
                s.version = None;
                s.notes.clear();
            });
        }
        Ok(Some((found, notes, page))) => {
            let skipped = !manual && skip.as_deref() == Some(found.version.as_str());
            let version = found.version.clone();
            if let Ok(mut s) = shared().lock() {
                s.found = Some(found);
            }
            set(|s| {
                s.state = "available";
                s.version = Some(version);
                s.notes = notes;
                s.page = page;
                s.skipped = skipped;
            });
        }
        Err(e) => set(|s| {
            s.state = "failed";
            s.error = Some(format!("{e:#}"));
        }),
    }
    end();
}

/// Marks the available version as skipped (the setting is saved by the caller).
pub fn mark_skipped() {
    set(|s| s.skipped = true);
}

fn agent() -> Result<ureq::Agent> {
    let tls = native_tls::TlsConnector::new().map_err(|e| anyhow!(tr!("update.cant_connect_error", error = e)))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("Ditto/", env!("CARGO_PKG_VERSION")))
        .build())
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String> {
    let resp = agent.get(url).set("Accept", "application/vnd.github+json").call().map_err(|e| anyhow!(tr!("update.cant_connect_error", error = e)))?;
    Ok(resp.into_string()?)
}

/// A found update, the changelog since this version and the release page.
type FindResult = Option<(Found, Vec<Release>, Option<String>)>;

/// The newest release if it's newer than this build, with the changelog
/// since this version and the release page.
fn find() -> Result<FindResult> {
    let agent = agent()?;
    let url = std::env::var("DITTO_UPDATE_URL").unwrap_or_else(|_| LATEST_URL.into());
    let rel: Value = serde_json::from_str(&get_text(&agent, &url)?)?;
    let tag = rel.get("tag_name").and_then(Value::as_str).unwrap_or_default();
    let version = tag.trim_start_matches('v').to_string();
    if !changelog::newer(&version, CURRENT) {
        return Ok(None);
    }
    let assets: Vec<(String, String)> = rel
        .get("assets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a.get("name")?.as_str()?.to_string(), a.get("browser_download_url")?.as_str()?.to_string())))
        .collect();
    let suffix = if installed() { "-windows-x64-setup.exe" } else { "-windows-x64-portable.exe" };
    let (asset_name, asset_url) = assets.iter().find(|(n, _)| n.ends_with(suffix)).cloned().ok_or_else(|| anyhow!(tr!("update.no_download")))?;
    let sums_url = assets.iter().find(|(n, _)| n == "SHA256SUMS.txt").map(|(_, u)| u.clone()).ok_or_else(|| anyhow!(tr!("update.no_checksums")))?;
    // The notes are a nicety: a release without them still updates.
    let notes = assets
        .iter()
        .find(|(n, _)| n == "CHANGELOG.md")
        .and_then(|(_, u)| get_text(&agent, u).ok())
        .map(|md| changelog::between(&changelog::parse(&md), CURRENT, &version))
        .unwrap_or_default();
    let page = rel.get("html_url").and_then(Value::as_str).map(str::to_string);
    Ok(Some((Found { version, asset_name, asset_url, sums_url }, notes, page)))
}

/// "Update": downloads the new version, checks it, installs it and restarts.
pub fn install() {
    std::thread::spawn(|| {
        if !begin() {
            return;
        }
        if let Err(e) = install_blocking() {
            set(|s| {
                s.state = "failed";
                s.error = Some(format!("{e:#}"));
            });
        }
        end();
    });
}

fn install_blocking() -> Result<()> {
    let found = shared().lock().ok().and_then(|s| s.found.clone()).ok_or_else(|| anyhow!(tr!("update.nothing_to_install")))?;
    set(|s| {
        s.state = "downloading";
        s.error = None;
        s.done = 0;
        s.total = 0;
    });
    let agent = agent()?;
    let sums = get_text(&agent, &found.sums_url)?;
    let expected = expected_hash(&sums, &found.asset_name).ok_or_else(|| anyhow!(tr!("update.no_checksums")))?;
    let exe = std::env::current_exe()?;
    let pid = std::process::id().to_string();

    if installed() {
        let dir = std::env::temp_dir().join("ditto-update");
        std::fs::create_dir_all(&dir)?;
        let setup = dir.join(&found.asset_name);
        download(&agent, &found.asset_url, &setup, &expected)?;
        set(|s| s.state = "installing");
        stop_audio();
        // The installer waits for this process to exit, then starts Ditto again.
        std::process::Command::new(&setup)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/relaunch=1", &format!("/waitpid={pid}")])
            .spawn()
            .context(tr!("update.cant_start_installer"))?;
    } else {
        let new = sibling(&exe, "new");
        let old = sibling(&exe, "old");
        if let Err(e) = std::fs::File::create(&new) {
            bail!(tr!("update.cant_write_error", error = e));
        }
        if let Err(e) = download(&agent, &found.asset_url, &new, &expected) {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
        set(|s| s.state = "installing");
        // Windows lets a running exe be renamed, so the new one can take its place now.
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| anyhow!(tr!("update.cant_write_error", error = e)))?;
        if let Err(e) = std::fs::rename(&new, &exe) {
            let _ = std::fs::rename(&old, &exe);
            bail!(tr!("update.cant_write_error", error = e));
        }
        stop_audio();
        if let Err(e) = std::process::Command::new(&exe).args(["--updated-from", &pid]).spawn() {
            // Put the old version back rather than leave a copy that won't start.
            let _ = std::fs::rename(&exe, &new);
            let _ = std::fs::rename(&old, &exe);
            bail!(tr!("update.cant_restart_error", error = e));
        }
    }
    if let Some(app) = shared().lock().ok().and_then(|s| s.app.clone()) {
        app.exit(0);
    }
    Ok(())
}

fn stop_audio() {
    let host = shared().lock().ok().and_then(|s| s.host.clone());
    if let Some(mut h) = host.as_ref().and_then(|h| h.lock().ok()) {
        h.stop_engine();
    };
}

/// `ditto.exe` -> `ditto.exe.new`
fn sibling(exe: &Path, ext: &str) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

/// Downloads `url` to `out` with progress, and checks its SHA-256.
fn download(agent: &ureq::Agent, url: &str, out: &Path, expected: &str) -> Result<()> {
    let resp = agent.get(url).call().map_err(|e| anyhow!(tr!("update.download_failed_error", error = e)))?;
    let total: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut file = std::fs::File::create(out).map_err(|e| anyhow!(tr!("update.cant_write_error", error = e)))?;
    let mut reader = resp.into_reader();
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let (mut done, mut last) = (0u64, Instant::now());
    loop {
        let n = reader.read(&mut buf).map_err(|e| anyhow!(tr!("update.download_failed_error", error = e)))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            set(|s| {
                s.done = done;
                s.total = total;
            });
        }
    }
    file.flush()?;
    drop(file);
    let got = hex(&hash.finalize());
    if (total > 0 && done != total) || got != expected {
        let _ = std::fs::remove_file(out);
        bail!(tr!("update.bad_download"));
    }
    set(|s| {
        s.done = done;
        s.total = done;
    });
    Ok(())
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// `name`'s hash in a `sha256sum`-style list.
fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let h = it.next()?;
        let n = it.next()?.trim_start_matches('*');
        (n == name).then(|| h.to_ascii_lowercase())
    })
}

/// Run first thing in `main`. After an update the new copy waits for the old
/// one to exit (or the single-instance check would hand over to it), then
/// removes the old exe.
pub fn after_start(args: &[String]) {
    if let Some(pid) = args.iter().position(|a| a == "--updated-from").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        wait_for_exit(pid);
    }
    if let Ok(exe) = std::env::current_exe() {
        let old = sibling(&exe, "old");
        for _ in 0..10 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

#[cfg(windows)]
fn wait_for_exit(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, 20_000);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(not(windows))]
fn wait_for_exit(_pid: u32) {}

/// Whether this exe is the one the installer put there.
#[cfg(windows)]
fn installed() -> bool {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key: Vec<u16> = UNINSTALL_KEY.encode_utf16().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), w!("InstallLocation"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    if r.is_err() {
        return false;
    }
    let location = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    std::env::current_exe().ok().and_then(|e| e.parent().map(norm)).is_some_and(|dir| dir == norm(Path::new(&location)))
}

#[cfg(not(windows))]
fn installed() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_checksum_lists() {
        let sums = "ABC123  ditto-v1.1.0-windows-x64-setup.exe\ndef456 *ditto-v1.1.0-windows-x64-portable.exe\n";
        assert_eq!(expected_hash(sums, "ditto-v1.1.0-windows-x64-setup.exe").as_deref(), Some("abc123"));
        assert_eq!(expected_hash(sums, "ditto-v1.1.0-windows-x64-portable.exe").as_deref(), Some("def456"));
        assert_eq!(expected_hash(sums, "other.exe"), None);
    }

    #[test]
    fn names_siblings() {
        assert_eq!(sibling(Path::new("C:\\Ditto\\ditto.exe"), "old"), PathBuf::from("C:\\Ditto\\ditto.exe.old"));
    }
}
