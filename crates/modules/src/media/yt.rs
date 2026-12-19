//! YouTube through yt-dlp: search, look up links, download audio to the cache.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One video, as search results and queue items carry it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Video {
    pub id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub live: bool,
}

/// Results when the cap is not given.
pub const SEARCH_COUNT: u32 = 12;

pub fn looks_like_url(q: &str) -> bool {
    let q = q.trim();
    q.starts_with("http://") || q.starts_with("https://") || q.starts_with("www.") || q.starts_with("youtu.be/") || q.starts_with("youtube.com/")
}

/// Searches YouTube, or looks up a link (a playlist link gives every video).
pub fn search(mut cmd: Command, query: &str, count: u32) -> Result<Vec<Video>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let target = if looks_like_url(q) {
        if q.starts_with("http") { q.to_string() } else { format!("https://{q}") }
    } else {
        format!("ytsearch{count}:{q}")
    };
    let out = cmd.args(["-J", "--flat-playlist", "--skip-download", "--"]).arg(&target).output().context("running yt-dlp")?;
    if !out.status.success() {
        bail!("{}", last_error(&out.stderr));
    }
    let v: Value = serde_json::from_slice(&out.stdout).context("yt-dlp gave bad JSON")?;
    Ok(parse_results(&v))
}

/// The useful line of yt-dlp's stderr ("ERROR: ...").
fn last_error(stderr: &[u8]) -> String {
    let s = String::from_utf8_lossy(stderr);
    s.lines().rev().find(|l| l.starts_with("ERROR")).or_else(|| s.lines().rev().find(|l| !l.trim().is_empty())).unwrap_or("yt-dlp failed").trim_start_matches("ERROR: ").to_string()
}

fn parse_results(v: &Value) -> Vec<Video> {
    match v.get("entries").and_then(Value::as_array) {
        Some(list) => list.iter().filter_map(parse_video).collect(),
        None => parse_video(v).into_iter().collect(),
    }
}

fn parse_video(v: &Value) -> Option<Video> {
    let id = v.get("id")?.as_str()?.to_string();
    // Flat results can list channels or playlists too; keep videos only.
    if v.get("ie_key").and_then(Value::as_str).is_some_and(|k| k != "Youtube") {
        return None;
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let url = s("webpage_url").or_else(|| s("url").filter(|u| u.starts_with("http"))).unwrap_or_else(|| format!("https://www.youtube.com/watch?v={id}"));
    let live = matches!(v.get("live_status").and_then(Value::as_str), Some("is_live" | "is_upcoming")) || v.get("is_live").and_then(Value::as_bool).unwrap_or(false);
    Some(Video {
        title: s("title").unwrap_or_else(|| id.clone()),
        channel: s("channel").or_else(|| s("uploader")).unwrap_or_default(),
        duration: v.get("duration").and_then(Value::as_f64),
        live,
        id,
        url,
    })
}

/// Where a video's audio is cached. Ids are checked so they can't name
/// another folder.
pub fn cache_file(cache: &Path, id: &str) -> Result<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("bad video id {id:?}");
    }
    Ok(cache.join(format!("{id}.m4a")))
}

/// Downloads a video's audio (AAC in MP4) into the cache. Blocks.
pub fn download(mut cmd: Command, video: &Video, cache: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(cache)?;
    let out = cache_file(cache, &video.id)?;
    if out.is_file() {
        touch(&out);
        return Ok(out);
    }
    let part = cache.join(format!("{}.download", video.id));
    let _ = std::fs::remove_file(&part);
    let res = cmd
        .args(["-f", "140/bestaudio[ext=m4a]", "--no-playlist", "--no-part", "--fixup", "never", "--quiet", "-o"])
        .arg(&part)
        .arg("--")
        .arg(&video.url)
        .output()
        .context("running yt-dlp")?;
    if !res.status.success() || !part.is_file() {
        let _ = std::fs::remove_file(&part);
        return Err(anyhow!("{}", last_error(&res.stderr)));
    }
    std::fs::rename(&part, &out)?;
    Ok(out)
}

/// Marks a cached file as just used, so pruning keeps it.
pub fn touch(p: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().append(true).open(p) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Deletes the least recently used cached files until the cache fits in
/// `cap` bytes. Never deletes `keep`.
pub fn prune(cache: &Path, cap: u64, keep: &[PathBuf]) {
    let Ok(rd) = std::fs::read_dir(cache) else { return };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (e.path(), m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .filter(|(p, _, _)| p.extension().is_some_and(|x| x == "m4a"))
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.2);
    for (p, len, _) in files {
        if total <= cap {
            break;
        }
        if keep.contains(&p) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_search_results() {
        let v = json!({ "entries": [
            { "id": "abc", "url": "https://www.youtube.com/watch?v=abc", "title": "A", "channel": "Ch", "duration": 61.0, "ie_key": "Youtube", "live_status": null },
            { "id": "UCxyz", "url": "https://www.youtube.com/channel/UCxyz", "title": "A channel", "ie_key": "YoutubeTab" },
            { "id": "live1", "title": "Live", "uploader": "Up", "duration": null, "ie_key": "Youtube", "live_status": "is_live" },
        ]});
        let r = parse_results(&v);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], Video { id: "abc".into(), url: "https://www.youtube.com/watch?v=abc".into(), title: "A".into(), channel: "Ch".into(), duration: Some(61.0), live: false });
        assert_eq!(r[1].url, "https://www.youtube.com/watch?v=live1");
        assert_eq!(r[1].channel, "Up");
        assert!(r[1].live);
    }

    #[test]
    fn single_video_lookup() {
        let v = json!({ "id": "abc", "webpage_url": "https://www.youtube.com/watch?v=abc", "title": "A", "duration": 10 });
        assert_eq!(parse_results(&v).len(), 1);
    }

    #[test]
    fn rejects_odd_ids() {
        let d = Path::new("c");
        assert!(cache_file(d, "dQw4w9WgXcQ").is_ok());
        assert!(cache_file(d, "../x").is_err());
        assert!(cache_file(d, "").is_err());
    }

    #[test]
    fn prunes_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let mk = |n: &str, len: usize, age: u64| {
            let p = dir.path().join(n);
            std::fs::write(&p, vec![0u8; len]).unwrap();
            let f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
            f.set_modified(SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
            p
        };
        let old = mk("old.m4a", 100, 300);
        let mid = mk("mid.m4a", 100, 200);
        let new = mk("new.m4a", 100, 100);
        prune(dir.path(), 150, &[mid.clone()]);
        assert!(!old.exists());
        assert!(mid.exists());
        assert!(!new.exists());
    }

    #[test]
    fn urls() {
        assert!(looks_like_url("https://youtu.be/x"));
        assert!(looks_like_url("youtu.be/x"));
        assert!(!looks_like_url("lofi beats"));
    }
}
