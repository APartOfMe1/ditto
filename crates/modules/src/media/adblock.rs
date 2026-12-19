//! Ad blocking for the built-in browser: uBlock Origin Lite, downloaded from
//! its GitHub releases into `<data>/browser-extensions/ubol` and loaded by
//! WebView2 as an unpacked extension. Off by default.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use ditto_strings::tr;
use serde_json::Value;

const RELEASES: &str = "https://api.github.com/repos/uBlockOrigin/uBOL-home/releases/latest";

pub fn dir(root: &Path) -> PathBuf {
    root.join("browser-extensions").join("ubol")
}

pub fn installed(root: &Path) -> bool {
    dir(root).join("manifest.json").is_file()
}

/// Turned off leaves the files (the browser may still hold them) and drops a
/// marker the browser panel checks: `browser-extensions/off`.
fn off_marker(root: &Path) -> PathBuf {
    root.join("browser-extensions").join("off")
}

pub fn enabled(root: &Path) -> bool {
    installed(root) && !off_marker(root).exists()
}

pub fn set_enabled(root: &Path, on: bool) {
    let m = off_marker(root);
    if on {
        let _ = std::fs::remove_file(m);
    } else {
        if let Some(d) = m.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(m, b"");
    }
}

/// Downloads and unpacks it on a thread; the outcome (its version or an
/// error) arrives on the receiver.
pub fn install(root: PathBuf) -> Receiver<Result<String, String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(install_blocking(&root).map_err(|e| format!("{e:#}")));
    });
    rx
}

fn install_blocking(root: &Path) -> Result<String> {
    let tls = native_tls::TlsConnector::new().map_err(|e| anyhow!(tr!("library.tls_setup_failed_error", error = e)))?;
    let agent = ureq::AgentBuilder::new().tls_connector(std::sync::Arc::new(tls)).timeout_connect(Duration::from_secs(15)).user_agent("Ditto").build();
    let text = agent.get(RELEASES).call().map_err(|e| anyhow!(tr!("library.download_failed_error", error = e)))?.into_string()?;
    let rel: Value = serde_json::from_str(&text)?;
    let (name, url) = chromium_asset(&rel).ok_or_else(|| anyhow!("no Chromium build in uBlock Origin Lite's latest release"))?;
    let mut bytes = Vec::new();
    agent.get(&url).call().map_err(|e| anyhow!(tr!("library.download_failed_error", error = e)))?.into_reader().take(64 << 20).read_to_end(&mut bytes)?;
    let out = dir(root);
    let tmp = out.with_extension("part");
    let _ = std::fs::remove_dir_all(&tmp);
    unzip(&bytes, &tmp)?;
    let _ = std::fs::remove_dir_all(&out);
    std::fs::rename(&tmp, &out)?;
    Ok(name)
}

/// The release's `*.chromium.zip` asset: (name, download URL).
fn chromium_asset(rel: &Value) -> Option<(String, String)> {
    rel.get("assets")?.as_array()?.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?;
        let url = a.get("browser_download_url")?.as_str()?;
        (name.ends_with(".chromium.zip") && url.starts_with("https://github.com/")).then(|| (name.to_string(), url.to_string()))
    })
}

/// Unpacks so `manifest.json` ends up directly in `to`, whether or not the
/// zip has a top folder. Paths that would escape `to` are skipped.
fn unzip(bytes: &[u8], to: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a zip")?;
    let prefix = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().and_then(|f| f.enclosed_name()))
        .find(|p| p.file_name().is_some_and(|n| n == "manifest.json"))
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .ok_or_else(|| anyhow!("no manifest.json in the zip"))?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(p) = f.enclosed_name() else { continue };
        let Ok(rel) = p.strip_prefix(&prefix) else { continue };
        let dest = to.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&dest)?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::io::copy(&mut f, &mut std::fs::File::create(&dest)?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn picks_the_chromium_zip() {
        let rel = serde_json::json!({ "assets": [
            { "name": "uBOLite_2026.1.1.firefox.zip", "browser_download_url": "https://github.com/x/f.zip" },
            { "name": "uBOLite_2026.1.1.chromium.zip", "browser_download_url": "https://github.com/x/c.zip" },
        ]});
        assert_eq!(chromium_asset(&rel).unwrap().1, "https://github.com/x/c.zip");
    }

    #[test]
    fn unzips_with_or_without_a_top_folder() {
        for top in ["", "uBOLite.chromium/"] {
            let mut buf = Vec::new();
            {
                let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                let o = zip::write::SimpleFileOptions::default();
                z.start_file(format!("{top}manifest.json"), o).unwrap();
                z.write_all(b"{}").unwrap();
                z.start_file(format!("{top}js/a.js"), o).unwrap();
                z.write_all(b"1").unwrap();
                z.finish().unwrap();
            }
            let d = tempfile::tempdir().unwrap();
            unzip(&buf, d.path()).unwrap();
            assert!(d.path().join("manifest.json").is_file());
            assert!(d.path().join("js/a.js").is_file());
        }
    }

    /// Needs the internet: downloads the real thing.
    #[test]
    #[ignore]
    fn installs_real_ubol() {
        let d = tempfile::tempdir().unwrap();
        let v = install(d.path().to_path_buf()).recv().unwrap().unwrap();
        println!("{v}");
        assert!(installed(d.path()));
    }
}
