//! Storage: everything lives in one data folder, by default
//! `%LOCALAPPDATA%\Ditto`. Portable mode keeps it next to the exe instead,
//! with `portable.json` beside the exe saying where it is.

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
    /// Resolves the data folder for an exe living in `exe_dir`. `DITTO_DATA`
    /// overrides everything. A `portable.json` or a `data` folder beside the
    /// exe means portable mode: the data stays next to the exe (or where
    /// `portable.json` points). Otherwise it's `%LOCALAPPDATA%\Ditto`, which
    /// works wherever the exe lives, Program Files included; a `location.json`
    /// there points elsewhere once the folder has been moved in Settings.
    pub fn resolve(exe_dir: &Path) -> Result<Self> {
        if let Ok(dir) = std::env::var("DITTO_DATA") {
            return Self::at(PathBuf::from(dir));
        }
        let local = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Ditto"));
        Self::resolve_with(exe_dir, local.as_deref())
    }

    fn resolve_with(exe_dir: &Path, local: Option<&Path>) -> Result<Self> {
        let portable = exe_dir.join("portable.json").is_file() || exe_dir.join("data").is_dir();
        match local {
            Some(base) if !portable => Self::resolve_pointer(base, "location.json", "."),
            _ => Self::resolve_pointer(exe_dir, "portable.json", "data"),
        }
    }

    /// The data folder named by `base/pointer` (relative paths are from
    /// `base`), or `base/default` if there's no pointer yet.
    fn resolve_pointer(base: &Path, pointer: &str, default: &str) -> Result<Self> {
        let pointer_file = base.join(pointer);
        let rel = match std::fs::read_to_string(&pointer_file) {
            Ok(text) => serde_json::from_str::<Pointer>(&text).map(|p| p.data_dir).unwrap_or_else(|_| default.into()),
            Err(_) => default.into(),
        };
        let root = match rel.as_str() {
            "." | "" => base.to_path_buf(),
            r if Path::new(r).is_absolute() => PathBuf::from(r),
            r => base.join(r),
        };
        let mut d = Self::at(root)?;
        if pointer == "portable.json" && !pointer_file.exists() {
            // Marks the folder as portable, so it stays that way.
            let p = Pointer { data_dir: default.into() };
            std::fs::write(&pointer_file, serde_json::to_string_pretty(&p)?).ok();
        }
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
            if e.file_name() == "webview" || e.file_name() == "media-cache" {
                continue; // caches: recreated on demand
            }
            if e.file_name() == "browser-profile-PRIVATE" {
                continue; // sign-ins stay where they are, never copied anywhere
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
    fn defaults_to_local_app_data_and_relocates() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Program Files").join("Ditto");
        std::fs::create_dir_all(&exe).unwrap();
        let local = tmp.path().join("LocalAppData").join("Ditto");
        let mut d = DataDir::resolve_with(&exe, Some(&local)).unwrap();
        assert_eq!(d.root(), local);
        assert!(!exe.join("portable.json").exists() && !exe.join("data").exists());
        assert!(d.path("library/clips").is_dir());
        std::fs::write(d.path("presets/x.json"), "{}").unwrap();
        assert_eq!(d.relative(&d.path("library/clips/a.flac")).as_deref(), Some("library/clips/a.flac"));

        let new_root = tmp.path().join("usb");
        d.relocate(&new_root).unwrap();
        assert!(new_root.join("presets/x.json").exists());
        let again = DataDir::resolve_with(&exe, Some(&local)).unwrap();
        assert_eq!(again.root(), new_root);
    }

    #[test]
    fn keeps_portable_data_next_to_the_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join("LocalAppData").join("Ditto");
        // An existing data folder (from before portable.json existed).
        let exe = tmp.path().join("old");
        std::fs::create_dir_all(exe.join("data")).unwrap();
        let d = DataDir::resolve_with(&exe, Some(&local)).unwrap();
        assert_eq!(d.root(), exe.join("data"));
        assert!(exe.join("portable.json").exists());
        assert!(!local.exists());

        // A portable.json pointing somewhere else, then moved in Settings.
        let exe2 = tmp.path().join("usb-app");
        std::fs::create_dir_all(&exe2).unwrap();
        std::fs::write(exe2.join("portable.json"), r#"{"data_dir":"stuff"}"#).unwrap();
        let mut d = DataDir::resolve_with(&exe2, Some(&local)).unwrap();
        assert_eq!(d.root(), exe2.join("stuff"));
        let moved = tmp.path().join("moved");
        d.relocate(&moved).unwrap();
        assert_eq!(DataDir::resolve_with(&exe2, Some(&local)).unwrap().root(), moved);

        // No %LOCALAPPDATA%: next to the exe, as before.
        let exe3 = tmp.path().join("bare");
        std::fs::create_dir_all(&exe3).unwrap();
        assert_eq!(DataDir::resolve_with(&exe3, None).unwrap().root(), exe3.join("data"));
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
