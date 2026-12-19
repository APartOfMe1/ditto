//! Portable storage: everything lives in one data folder, by default `data`
//! next to the exe. `portable.json` beside the exe says where it is.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Pointer {
    /// Absolute, or relative to the exe's folder.
    data_dir: String,
}

#[derive(Clone, Debug)]
pub struct DataDir {
    root: PathBuf,
    pointer_file: Option<PathBuf>,
}

pub const SUBDIRS: &[&str] = &["presets", "library", "library/clips", "songs", "models", "voice-model", "extensions", "themes", "backups", "webview"];

impl DataDir {
    /// Resolves the data folder for an exe living in `exe_dir`, creating
    /// `portable.json` and the folder on first run. `DITTO_DATA` overrides.
    pub fn resolve(exe_dir: &Path) -> Result<Self> {
        if let Ok(dir) = std::env::var("DITTO_DATA") {
            return Self::at(PathBuf::from(dir));
        }
        let pointer_file = exe_dir.join("portable.json");
        let rel = match std::fs::read_to_string(&pointer_file) {
            Ok(text) => serde_json::from_str::<Pointer>(&text).map(|p| p.data_dir).unwrap_or_else(|_| "data".into()),
            Err(_) => {
                let p = Pointer { data_dir: "data".into() };
                std::fs::write(&pointer_file, serde_json::to_string_pretty(&p)?).ok();
                p.data_dir
            }
        };
        let root = if Path::new(&rel).is_absolute() { PathBuf::from(rel) } else { exe_dir.join(rel) };
        let mut d = Self::at(root)?;
        d.pointer_file = Some(pointer_file);
        Ok(d)
    }

    /// Uses `root` directly (tests, overrides).
    pub fn at(root: PathBuf) -> Result<Self> {
        for s in SUBDIRS {
            std::fs::create_dir_all(root.join(s)).with_context(|| format!("creating {}", root.join(s).display()))?;
        }
        Ok(Self { root, pointer_file: None })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        // Paths from the UI use '/', which Explorer doesn't understand.
        rel.split(['/', '\\']).filter(|s| !s.is_empty()).fold(self.root.clone(), |p, s| p.join(s))
    }

    /// Turns an absolute path inside the data folder into a portable relative one.
    pub fn relative(&self, p: &Path) -> Option<String> {
        p.strip_prefix(&self.root).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
    }

    /// Moves everything to `new_root` and points `portable.json` at it.
    pub fn relocate(&mut self, new_root: &Path) -> Result<()> {
        std::fs::create_dir_all(new_root)?;
        copy_dir(&self.root, new_root)?;
        if let Some(ptr) = &self.pointer_file {
            let p = Pointer { data_dir: new_root.to_string_lossy().into_owned() };
            std::fs::write(ptr, serde_json::to_string_pretty(&p)?)?;
        }
        self.root = new_root.to_path_buf();
        Ok(())
    }

    /// Bytes used per top-level folder, for the storage panel.
    pub fn usage(&self) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = ["library", "songs", "models", "voice-model", "extensions", "presets", "themes", "backups"]
            .iter()
            .map(|s| (s.to_string(), dir_size(&self.root.join(s))))
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dst = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            if e.file_name() == "webview" {
                continue; // browser cache: recreated on demand
            }
            copy_dir(&e.path(), &dst)?;
        } else {
            std::fs::copy(e.path(), dst)?;
        }
    }
    Ok(())
}

/// Reads JSON, falling back to the default if the file is missing or bad.
pub fn load_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Writes JSON atomically (temp file + rename) so a crash never corrupts it.
pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_pointer_and_folders_and_relocates() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("app");
        std::fs::create_dir_all(&exe).unwrap();
        let mut d = DataDir::resolve(&exe).unwrap();
        assert_eq!(d.root(), exe.join("data"));
        assert!(exe.join("portable.json").exists());
        assert!(d.path("library/clips").is_dir());
        std::fs::write(d.path("presets/x.json"), "{}").unwrap();
        assert_eq!(d.relative(&d.path("library/clips/a.flac")).as_deref(), Some("library/clips/a.flac"));

        let new_root = tmp.path().join("usb");
        d.relocate(&new_root).unwrap();
        assert!(new_root.join("presets/x.json").exists());
        let again = DataDir::resolve(&exe).unwrap();
        assert_eq!(again.root(), new_root);
    }

    #[test]
    fn json_round_trip_and_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("s.json");
        let v: Vec<u32> = load_json(&p);
        assert!(v.is_empty());
        save_json(&p, &vec![1u32, 2]).unwrap();
        let v: Vec<u32> = load_json(&p);
        assert_eq!(v, vec![1, 2]);
    }
}
