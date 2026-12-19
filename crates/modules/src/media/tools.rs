//! yt-dlp and Deno (which yt-dlp needs for YouTube's JS checks): downloaded
//! into `<data>/tools` on first use, never shipped with Ditto. yt-dlp updates
//! itself once a day.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use ditto_strings::tr;
use sha2::{Digest, Sha256};

#[cfg(windows)]
const YTDLP: &str = "yt-dlp.exe";
#[cfg(not(windows))]
const YTDLP: &str = "yt-dlp";
#[cfg(windows)]
const DENO: &str = "deno.exe";
#[cfg(not(windows))]
const DENO: &str = "deno";

#[cfg(windows)]
const YTDLP_ASSET: &str = "yt-dlp.exe";
#[cfg(not(windows))]
const YTDLP_ASSET: &str = "yt-dlp_linux";
#[cfg(windows)]
const DENO_ASSET: &str = "deno-x86_64-pc-windows-msvc.zip";
#[cfg(not(windows))]
const DENO_ASSET: &str = "deno-x86_64-unknown-linux-gnu.zip";

const YTDLP_BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const DENO_BASE: &str = "https://github.com/denoland/deno/releases/latest/download/";

pub fn ytdlp_path(dir: &Path) -> PathBuf {
    dir.join(YTDLP)
}

pub fn deno_path(dir: &Path) -> PathBuf {
    dir.join(DENO)
}

pub fn ready(dir: &Path) -> bool {
    ytdlp_path(dir).is_file() && deno_path(dir).is_file()
}

/// A yt-dlp command with Deno wired in, that opens no console window.
pub fn command(dir: &Path) -> Command {
    let mut c = Command::new(ytdlp_path(dir));
    c.arg("--js-runtimes").arg(format!("deno:{}", deno_path(dir).display()));
    c.args(["--no-warnings", "--no-progress", "--ignore-config"]);
    hide_window(&mut c);
    c
}

#[cfg(windows)]
pub fn hide_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    c.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub fn hide_window(_c: &mut Command) {}

/// yt-dlp's version, e.g. "2026.12.12".
pub fn version(dir: &Path) -> Option<String> {
    let mut c = Command::new(ytdlp_path(dir));
    c.arg("--version");
    hide_window(&mut c);
    let out = c.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[derive(Clone, Debug)]
pub enum Install {
    Progress { done: u64, total: u64 },
    Done(Result<String, String>),
}

/// Downloads both tools on a thread. Progress, then the outcome (yt-dlp's
/// version or an error), arrive on the receiver.
pub fn install(dir: PathBuf) -> Receiver<Install> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let r = install_blocking(&dir, &tx).map(|_| version(&dir).unwrap_or_default()).map_err(|e| format!("{e:#}"));
        let _ = tx.send(Install::Done(r));
    });
    rx
}

fn agent() -> Result<ureq::Agent> {
    let tls = native_tls::TlsConnector::new().map_err(|e| anyhow!(tr!("library.tls_setup_failed_error", error = e)))?;
    Ok(ureq::AgentBuilder::new().tls_connector(std::sync::Arc::new(tls)).timeout_connect(Duration::from_secs(15)).build())
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String> {
    let resp = agent.get(url).call().map_err(|e| anyhow!(tr!("library.download_failed_error", error = e)))?;
    Ok(resp.into_string()?)
}

/// Downloads `url` to `out`, reporting progress, and returns its SHA-256.
fn get_file(agent: &ureq::Agent, url: &str, out: &Path, base: u64, tx: &Sender<Install>, grand: &mut u64) -> Result<String> {
    let resp = agent.get(url).call().map_err(|e| anyhow!(tr!("library.download_failed_error", error = e)))?;
    let total: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    *grand += total;
    let mut file = std::fs::File::create(out)?;
    let mut reader = resp.into_reader();
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    let mut last = Instant::now();
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            let _ = tx.send(Install::Progress { done: base + done, total: *grand });
        }
    }
    file.flush()?;
    if total > 0 && done != total {
        bail!(tr!("library.download_was_cut_off_done", done = done, total = total));
    }
    Ok(hex(&hash.finalize()))
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Finds `name`'s hash in a `sha256sum`-style list.
fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let h = it.next()?;
        let n = it.next()?.trim_start_matches('*');
        (n == name).then(|| h.to_ascii_lowercase())
    })
}

/// The first SHA-256 in a text, whatever its layout (Deno's Windows checksum
/// is PowerShell's Get-FileHash output).
fn any_sha256(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_hexdigit()).find(|w| w.len() == 64).map(str::to_ascii_lowercase)
}

fn install_blocking(dir: &Path, tx: &Sender<Install>) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let agent = agent()?;
    let mut grand = 0u64;

    // yt-dlp, checked against its published SHA-256 list.
    let sums = get_text(&agent, &format!("{YTDLP_BASE}SHA2-256SUMS"))?;
    let want = expected_hash(&sums, YTDLP_ASSET).ok_or_else(|| anyhow!("{YTDLP_ASSET} isn't in yt-dlp's checksum list"))?;
    let part = dir.join(format!("{YTDLP}.part"));
    let got = get_file(&agent, &format!("{YTDLP_BASE}{YTDLP_ASSET}"), &part, 0, tx, &mut grand)?;
    if got != want {
        let _ = std::fs::remove_file(&part);
        bail!(tr!("media.download_didnt_match", name = "yt-dlp"));
    }
    let base = grand;

    // Deno, also checked, then unzipped.
    let sums = get_text(&agent, &format!("{DENO_BASE}{DENO_ASSET}.sha256sum"))?;
    let want = expected_hash(&sums, DENO_ASSET).or_else(|| any_sha256(&sums)).ok_or_else(|| anyhow!("Deno's checksum file has no hash"))?;
    let zip_path = dir.join(format!("{DENO_ASSET}.part"));
    let got = get_file(&agent, &format!("{DENO_BASE}{DENO_ASSET}"), &zip_path, base, tx, &mut grand)?;
    if got != want {
        let _ = std::fs::remove_file(&zip_path);
        bail!(tr!("media.download_didnt_match", name = "Deno"));
    }
    let deno_part = dir.join(format!("{DENO}.part"));
    {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&zip_path)?).context("Deno download isn't a zip")?;
        let mut entry = zip.by_name(DENO).context("deno isn't in its zip")?;
        let mut out = std::fs::File::create(&deno_part)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    let _ = std::fs::remove_file(&zip_path);
    make_executable(&deno_part);
    make_executable(&part);
    std::fs::rename(&deno_part, deno_path(dir))?;
    std::fs::rename(&part, ytdlp_path(dir))?;
    stamp(dir);
    Ok(())
}

#[cfg(unix)]
fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_executable(_p: &Path) {}

fn stamp_path(dir: &Path) -> PathBuf {
    dir.join("updated")
}

fn stamp(dir: &Path) {
    let _ = std::fs::write(stamp_path(dir), b"");
}

/// Runs `yt-dlp -U` on a thread if it hasn't run today. YouTube changes
/// often; an old yt-dlp stops working.
pub fn update_if_stale(dir: &Path) {
    let age = std::fs::metadata(stamp_path(dir)).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    if age.is_some_and(|a| a < Duration::from_secs(24 * 3600)) || !ready(dir) {
        return;
    }
    stamp(dir);
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let mut c = Command::new(ytdlp_path(&dir));
        c.args(["-U", "--no-warnings"]);
        hide_window(&mut c);
        let _ = c.output();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_hash_in_sum_list() {
        let sums = "abc123  yt-dlp\nDEF456  yt-dlp.exe\n789 *yt-dlp_linux\n";
        assert_eq!(expected_hash(sums, "yt-dlp.exe").as_deref(), Some("def456"));
        assert_eq!(expected_hash(sums, "yt-dlp_linux").as_deref(), Some("789"));
        assert_eq!(expected_hash(sums, "nope"), None);
    }

    #[test]
    fn reads_powershell_hash_output() {
        let text = "\r\nAlgorithm : SHA256\r\nHash      : EFDEB5D780FABA02B4AF2DDDAAAE6B360C188F97F0E43774DF56E0240B7AEADE\r\nPath      : C:\\a\\deno.zip\r\n";
        assert_eq!(expected_hash(text, "deno-x86_64-pc-windows-msvc.zip"), None);
        assert_eq!(any_sha256(text).as_deref(), Some("efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade"));
    }

    /// Downloads the real tools (needs the internet): DITTO_TEST_TOOLS=1.
    #[test]
    #[ignore]
    fn installs_real_tools() {
        let dir = tempfile::tempdir().unwrap();
        let rx = install(dir.path().to_path_buf());
        loop {
            match rx.recv().unwrap() {
                Install::Progress { .. } => {}
                Install::Done(r) => {
                    let v = r.unwrap();
                    println!("yt-dlp {v}");
                    assert!(ready(dir.path()));
                    break;
                }
            }
        }
    }
}
