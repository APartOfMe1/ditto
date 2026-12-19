//! Installed extensions: `<data>/extensions/<id>/manifest.json`.
//!
//! Kinds: `effect` (WASM code effect), `module` (HTML/JS page in a sandboxed
//! frame, with hotkey actions), `theme` (CSS). A `.vxpack` is a zip of one
//! extension folder, or of several plus Effect Builder effects and presets.
//!
//! Extensions found on disk that the user has not approved yet stay off:
//! approving grants the permissions the manifest asks for.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{anyhow, bail, Context, Result};
use ditto_engine::{EffectRegistry, ParamSpec, Params};
use serde::{Deserialize, Serialize};

use crate::storage::{load_json, save_json};
use crate::wasm_fx::{WasmCode, WasmEffect, TEMPLATE_WAT};
use ditto_strings::tr;

pub const API_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Effect,
    Module,
    Theme,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ParamDef {
    pub id: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: String,
    /// float (default), int, bool or choice.
    #[serde(rename = "type")]
    pub kind: String,
    pub options: Vec<String>,
    pub primary: bool,
}

impl ParamDef {
    fn spec(&self) -> ParamSpec {
        let name = if self.name.is_empty() { &self.id } else { &self.name };
        let mut s = match self.kind.as_str() {
            "bool" => ParamSpec::toggle(&self.id, name, self.default >= 0.5),
            "choice" => ParamSpec::choice(&self.id, name, &self.options.iter().map(|s| s.as_str()).collect::<Vec<_>>(), self.default as usize),
            "int" => ParamSpec::new(&self.id, name, self.min, self.max, self.default, &self.unit).int(),
            _ => ParamSpec::new(&self.id, name, self.min, self.max.max(self.min + 1e-6), self.default.clamp(self.min, self.max.max(self.min)), &self.unit),
        };
        s.primary = self.primary;
        s
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EffectSection {
    pub file: String,
    pub category: String,
    pub params: Vec<ParamDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ActionDef {
    pub id: String,
    pub name: String,
    /// Fires on press and release (otherwise press only).
    pub hold: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModuleSection {
    pub entry: String,
    pub title: String,
    /// SVG path data for the nav icon (24x24 box).
    pub icon: String,
    pub order: i32,
    pub actions: Vec<ActionDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ThemeSection {
    pub file: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default = "one")]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub kind: Kind,
    #[serde(default = "api_v")]
    pub api: u32,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<EffectSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<ModuleSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeSection>,
}

fn one() -> String {
    "1.0.0".into()
}
fn api_v() -> u32 {
    API_VERSION
}

/// The permissions a module can ask for.
pub const PERMISSIONS: &[&str] = &["voice", "library", "library.write", "vocoder", "timewarp", "network"];

/// What a permission lets a module do, as shown at install time.
pub fn describe_permission(p: &str) -> String {
    match p {
        "voice" => tr!("extensions.perm_voice"),
        "library" => tr!("extensions.perm_library"),
        "library.write" => tr!("extensions.perm_library_write"),
        "vocoder" => tr!("extensions.perm_vocoder"),
        "timewarp" => tr!("extensions.perm_timewarp"),
        "network" => tr!("extensions.perm_network"),
        other => tr!("extensions.perm_unknown", name = other),
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// id -> permissions the user approved. Present = approved.
    approved: BTreeMap<String, Vec<String>>,
    disabled: BTreeSet<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Installed {
    pub manifest: Manifest,
    #[serde(skip)]
    pub dir: PathBuf,
    pub folder: String,
    pub approved: bool,
    pub enabled: bool,
    pub error: Option<String>,
    /// Asks for permissions beyond what was approved (after an update).
    pub new_permissions: Vec<String>,
    pub tripped: bool,
    #[serde(skip)]
    pub trip_flag: Arc<AtomicBool>,
}

impl Installed {
    pub fn active(&self) -> bool {
        self.approved && self.enabled && self.error.is_none() && self.new_permissions.is_empty()
    }
}

pub struct Extensions {
    pub root: PathBuf,
    state: State,
    pub list: Vec<Installed>,
    stamp: Option<SystemTime>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') && !id.contains("..") && !id.starts_with('.')
}

/// Newest modification time of the files directly inside `dir` and one level down.
fn tree_stamp(dir: &Path) -> Option<SystemTime> {
    let mut best: Option<SystemTime> = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
    let mut visit = |p: &Path| {
        if let Ok(t) = std::fs::metadata(p).and_then(|m| m.modified()) {
            best = Some(best.map_or(t, |b| b.max(t)));
        }
    };
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            visit(&p);
            if p.is_dir() {
                if let Ok(rd2) = std::fs::read_dir(&p) {
                    for e2 in rd2.flatten() {
                        visit(&e2.path());
                    }
                }
            }
        }
    }
    best
}

impl Extensions {
    pub fn open(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let state = load_json(&root.join("state.json"));
        let mut x = Self { root, state, list: Vec::new(), stamp: None };
        x.scan();
        x
    }

    fn save_state(&self) {
        let _ = save_json(&self.root.join("state.json"), &self.state);
    }

    /// Re-reads every manifest.
    pub fn scan(&mut self) {
        self.stamp = tree_stamp(&self.root);
        let mut list = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let dir = e.path();
                if !dir.is_dir() {
                    continue;
                }
                let folder = e.file_name().to_string_lossy().into_owned();
                let text = match std::fs::read_to_string(dir.join("manifest.json")) {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                match serde_json::from_str::<Manifest>(&text) {
                    Ok(m) => {
                        let error = Self::check(&m, &dir).err().map(|e| format!("{e:#}"));
                        let approved_perms = self.state.approved.get(&m.id);
                        let new_permissions = approved_perms.map(|a| m.permissions.iter().filter(|p| !a.contains(p)).cloned().collect()).unwrap_or_default();
                        list.push(Installed {
                            approved: approved_perms.is_some(),
                            enabled: !self.state.disabled.contains(&m.id),
                            folder,
                            dir,
                            error,
                            new_permissions,
                            tripped: false,
                            trip_flag: Arc::new(AtomicBool::new(false)),
                            manifest: m,
                        });
                    }
                    Err(err) => list.push(Installed {
                        manifest: Manifest { id: folder.clone(), name: folder.clone(), version: one(), author: String::new(), description: String::new(), kind: Kind::Module, api: API_VERSION, permissions: vec![], effect: None, module: None, theme: None },
                        folder,
                        dir,
                        approved: false,
                        enabled: false,
                        error: Some(format!("manifest.json: {err}")),
                        new_permissions: vec![],
                        tripped: false,
                        trip_flag: Arc::new(AtomicBool::new(false)),
                    }),
                }
            }
        }
        // Duplicate ids: the first folder wins, the rest are flagged.
        let mut seen = BTreeSet::new();
        for x in &mut list {
            if !seen.insert(x.manifest.id.clone()) {
                x.error = Some(format!("another extension already uses the id {}", x.manifest.id));
            }
        }
        list.sort_by(|a, b| a.manifest.name.to_lowercase().cmp(&b.manifest.name.to_lowercase()));
        self.list = list;
    }

    fn check(m: &Manifest, dir: &Path) -> Result<()> {
        if !valid_id(&m.id) {
            bail!(tr!("extensions.id_may_only_use_letters"));
        }
        if m.api > API_VERSION {
            bail!(tr!("extensions.needs_newer_ditto_extension_api", api = m.api));
        }
        let file = |f: &str| -> Result<PathBuf> {
            if f.is_empty() || f.contains("..") || Path::new(f).is_absolute() {
                bail!(tr!("extensions.bad_file_path_file", file = f));
            }
            let p = dir.join(f);
            if !p.exists() {
                bail!(tr!("extensions.file_is_missing", file = f));
            }
            Ok(p)
        };
        match m.kind {
            Kind::Effect => {
                let e = m.effect.as_ref().ok_or_else(|| anyhow!(tr!("extensions.effect_needs_effect_section")))?;
                file(&e.file)?;
            }
            Kind::Module => {
                let md = m.module.as_ref().ok_or_else(|| anyhow!(tr!("extensions.module_needs_module_section")))?;
                file(&md.entry)?;
            }
            Kind::Theme => {
                let t = m.theme.as_ref().ok_or_else(|| anyhow!(tr!("extensions.theme_needs_theme_section")))?;
                file(&t.file)?;
            }
        }
        Ok(())
    }

    /// True when files changed on disk since the last scan (for hot reload).
    pub fn changed(&self) -> bool {
        tree_stamp(&self.root) != self.stamp
    }

    pub fn get(&self, id: &str) -> Option<&Installed> {
        self.list.iter().find(|x| x.manifest.id == id)
    }

    pub fn approve(&mut self, id: &str) -> Result<()> {
        let x = self.get(id).ok_or_else(|| anyhow!(tr!("extensions.no_extension_id", id = id)))?;
        let perms = x.manifest.permissions.clone();
        self.state.approved.insert(id.into(), perms);
        self.state.disabled.remove(id);
        self.save_state();
        self.scan();
        Ok(())
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) {
        if on {
            self.state.disabled.remove(id);
        } else {
            self.state.disabled.insert(id.into());
        }
        self.save_state();
        self.scan();
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let x = self.get(id).ok_or_else(|| anyhow!(tr!("extensions.no_extension_id", id = id)))?;
        let dir = x.dir.clone();
        if !dir.starts_with(&self.root) {
            bail!(tr!("extensions.refusing_to_delete_outside_extensions"));
        }
        std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
        self.state.approved.remove(id);
        self.state.disabled.remove(id);
        self.save_state();
        self.scan();
        Ok(())
    }

    /// Does the active extension `id` hold `perm`?
    pub fn allowed(&self, id: &str, perm: &str) -> bool {
        self.get(id).is_some_and(|x| x.active() && x.manifest.permissions.iter().any(|p| p == perm) && self.state.approved.get(id).is_some_and(|a| a.iter().any(|p| p == perm)))
    }

    /// Adds every active effect extension to the registry.
    pub fn register_effects(&mut self, reg: &mut EffectRegistry) -> Vec<(String, String)> {
        let mut errors = Vec::new();
        for x in &mut self.list {
            if x.manifest.kind != Kind::Effect || !x.active() {
                continue;
            }
            let sec = x.manifest.effect.clone().unwrap_or_default();
            let result = (|| -> Result<()> {
                let bytes = std::fs::read(x.dir.join(&sec.file))?;
                let code = WasmCode::compile(&bytes)?;
                let specs: Vec<ParamSpec> = sec.params.iter().map(|p| p.spec()).collect();
                let id = format!("ext.{}", x.manifest.id);
                let name = x.manifest.name.clone();
                // Fail now, not inside the factory.
                WasmEffect::new(&code, &id, &name, Params::new(specs.clone()), Arc::new(AtomicBool::new(false)))?;
                let flag = x.trip_flag.clone();
                let factory: ditto_engine::EffectFactory = Arc::new(move || {
                    let fx = WasmEffect::new(&code, &id, &name, Params::new(specs.clone()), flag.clone()).expect("checked at load");
                    Box::new(fx)
                });
                let cat = if sec.category.is_empty() { "Extensions".to_string() } else { sec.category.clone() };
                let author = if x.manifest.author.is_empty() { "extension".into() } else { x.manifest.author.clone() };
                reg.register(&cat, &x.manifest.description, &author, factory);
                Ok(())
            })();
            if let Err(e) = result {
                x.error = Some(format!("{e:#}"));
                errors.push((x.manifest.id.clone(), format!("{e:#}")));
            }
        }
        errors
    }

    pub fn refresh_trips(&mut self) -> bool {
        let mut changed = false;
        for x in &mut self.list {
            let t = x.trip_flag.load(std::sync::atomic::Ordering::Relaxed);
            if t != x.tripped {
                x.tripped = t;
                changed = true;
            }
        }
        changed
    }

    pub fn theme_css(&self, id: &str) -> Option<String> {
        let x = self.get(id).filter(|x| x.manifest.kind == Kind::Theme && x.active())?;
        std::fs::read_to_string(x.dir.join(&x.manifest.theme.as_ref()?.file)).ok()
    }

    /// Resolves a file inside an active module's folder (for the frame protocol).
    pub fn module_file(&self, id: &str, rel: &str) -> Option<PathBuf> {
        let x = self.get(id).filter(|x| x.manifest.kind == Kind::Module && x.active())?;
        let rel = rel.trim_start_matches('/');
        if rel.split(['/', '\\']).any(|p| p == ".." || p.contains(':')) {
            return None;
        }
        let rel = if rel.is_empty() { x.manifest.module.as_ref()?.entry.as_str() } else { rel };
        let p = x.dir.join(rel);
        p.starts_with(&x.dir).then_some(p).filter(|p| p.is_file())
    }

    // ------------------------------------------------ templates

    /// Creates a ready-to-edit extension folder. Returns its id.
    pub fn create_template(&mut self, kind: Kind, name: &str) -> Result<String> {
        let base = crate::composite::slug(name);
        let mut id = base.clone();
        let mut n = 2;
        while self.root.join(&id).exists() {
            id = format!("{base}-{n}");
            n += 1;
        }
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir)?;
        let manifest = match kind {
            Kind::Effect => {
                std::fs::write(dir.join("effect.wat"), TEMPLATE_WAT)?;
                std::fs::write(dir.join("README.md"), EFFECT_README)?;
                serde_json::json!({
                    "id": id, "name": name, "version": "0.1.0", "author": "you", "kind": "effect",
                    "description": "A starter code effect: gain and a tone control.",
                    "effect": { "file": "effect.wat", "category": "Extensions", "params": [
                        { "id": "gain", "name": "Gain", "min": -24, "max": 24, "default": 0, "unit": "dB", "primary": true },
                        { "id": "tone", "name": "Darken", "min": 0, "max": 1, "default": 0, "primary": true }
                    ]}
                })
            }
            Kind::Module => {
                std::fs::write(dir.join("index.html"), MODULE_HTML.replace("{{NAME}}", name))?;
                std::fs::write(dir.join("main.js"), MODULE_JS)?;
                serde_json::json!({
                    "id": id, "name": name, "version": "0.1.0", "author": "you", "kind": "module",
                    "description": "A starter module with a page and a hotkey.",
                    "permissions": ["voice"],
                    "module": { "entry": "index.html", "title": name, "order": 50,
                        "icon": "M12 3v18M3 12h18",
                        "actions": [{ "id": "random", "name": "Random preset", "hold": false }] }
                })
            }
            Kind::Theme => {
                std::fs::write(dir.join("theme.css"), THEME_CSS)?;
                serde_json::json!({ "id": id, "name": name, "version": "0.1.0", "author": "you", "kind": "theme",
                    "description": "A starter theme.", "theme": { "file": "theme.css" } })
            }
        };
        std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
        // You made it, so it's approved.
        self.state.approved.insert(id.clone(), manifest["permissions"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default());
        self.save_state();
        self.scan();
        Ok(id)
    }

    // ------------------------------------------------ packs

    /// Reads a `.vxpack` without installing it, for the approval dialog.
    pub fn inspect_pack(path: &Path) -> Result<PackInfo> {
        let pack = read_pack(path)?;
        Ok(pack.info())
    }

    /// Installs a pack. Extensions are approved with the permissions shown in
    /// `inspect_pack` (the caller asked the user first). Builder effects go to
    /// `effects_dir`, presets to `presets_dir`.
    pub fn install_pack(&mut self, path: &Path, effects_dir: &Path, presets_dir: &Path) -> Result<PackInfo> {
        let pack = read_pack(path)?;
        let info = pack.info();
        for (folder, files) in &pack.extensions {
            let m: Manifest = serde_json::from_slice(files.get("manifest.json").ok_or_else(|| anyhow!(tr!("extensions.folder_no_manifest_json", folder = folder)))?)?;
            if !valid_id(&m.id) {
                bail!(tr!("extensions.bad_extension_id_id", id = m.id));
            }
            let dir = self.root.join(&m.id);
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            for (rel, bytes) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(p, bytes)?;
            }
            self.state.approved.insert(m.id.clone(), m.permissions.clone());
            self.state.disabled.remove(&m.id);
        }
        for (name, bytes) in &pack.effects {
            std::fs::create_dir_all(effects_dir)?;
            std::fs::write(effects_dir.join(name), bytes)?;
        }
        for (name, bytes) in &pack.presets {
            std::fs::create_dir_all(presets_dir)?;
            std::fs::write(presets_dir.join(name), bytes)?;
        }
        self.save_state();
        self.scan();
        Ok(info)
    }

    /// Zips an extension folder (and/or builder effects) into a `.vxpack`.
    pub fn export_pack(&self, ids: &[String], effect_files: &[PathBuf], out: &Path) -> Result<()> {
        use std::io::Write;
        let f = std::fs::File::create(out)?;
        let mut zip = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let single = ids.len() == 1 && effect_files.is_empty();
        for id in ids {
            let x = self.get(id).ok_or_else(|| anyhow!(tr!("extensions.no_extension_id", id = id)))?;
            let prefix = if single { String::new() } else { format!("{}/", x.manifest.id) };
            for entry in walk(&x.dir) {
                let rel = entry.strip_prefix(&x.dir)?.to_string_lossy().replace('\\', "/");
                zip.start_file(format!("{prefix}{rel}"), opts)?;
                zip.write_all(&std::fs::read(&entry)?)?;
            }
        }
        for p in effect_files {
            let name = p.file_name().ok_or_else(|| anyhow!(tr!("extensions.bad_effect_path")))?.to_string_lossy();
            zip.start_file(format!("effects/{name}"), opts)?;
            zip.write_all(&std::fs::read(p)?)?;
        }
        zip.finish()?;
        Ok(())
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[derive(Clone, Debug, Serialize)]
pub struct PackExtension {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub version: String,
    pub author: String,
    pub description: String,
    pub permissions: Vec<(String, String)>,
    pub replaces: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PackInfo {
    pub extensions: Vec<PackExtension>,
    pub effects: Vec<String>,
    pub presets: Vec<String>,
}

struct Pack {
    /// folder -> (relative path -> bytes)
    extensions: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    effects: Vec<(String, Vec<u8>)>,
    presets: Vec<(String, Vec<u8>)>,
}

impl Pack {
    fn info(&self) -> PackInfo {
        let extensions = self
            .extensions
            .values()
            .filter_map(|files| serde_json::from_slice::<Manifest>(files.get("manifest.json")?).ok())
            .map(|m| PackExtension {
                permissions: m.permissions.iter().map(|p| (p.clone(), describe_permission(p))).collect(),
                id: m.id,
                name: m.name,
                kind: m.kind,
                version: m.version,
                author: m.author,
                description: m.description,
                replaces: false,
            })
            .collect();
        let name = |v: &Vec<(String, Vec<u8>)>| v.iter().map(|(n, b)| serde_json::from_slice::<serde_json::Value>(b).ok().and_then(|j| j["name"].as_str().map(String::from)).unwrap_or_else(|| n.clone())).collect();
        PackInfo { extensions, effects: name(&self.effects), presets: name(&self.presets) }
    }
}

const MAX_PACK_BYTES: u64 = 200 * 1024 * 1024;

fn read_pack(path: &Path) -> Result<Pack> {
    let f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(f).context("not a .vxpack (zip) file")?;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        if e.is_dir() {
            continue;
        }
        let Some(name) = e.enclosed_name() else { bail!(tr!("extensions.unsafe_path_in_pack_value", value = e.name())) };
        let name = name.to_string_lossy().replace('\\', "/");
        total += e.size();
        if total > MAX_PACK_BYTES {
            bail!(tr!("extensions.pack_is_larger_than_200"));
        }
        let mut buf = Vec::with_capacity(e.size() as usize);
        e.read_to_end(&mut buf)?;
        files.insert(name, buf);
    }
    let mut pack = Pack { extensions: BTreeMap::new(), effects: Vec::new(), presets: Vec::new() };
    let root_ext = files.contains_key("manifest.json");
    for (name, bytes) in files {
        if let Some(rest) = name.strip_prefix("effects/") {
            if rest.ends_with(".json") && !rest.contains('/') {
                pack.effects.push((rest.to_string(), bytes));
            }
            continue;
        }
        if let Some(rest) = name.strip_prefix("presets/") {
            if rest.ends_with(".json") && !rest.contains('/') {
                pack.presets.push((rest.to_string(), bytes));
            }
            continue;
        }
        if root_ext {
            pack.extensions.entry(String::new()).or_default().insert(name, bytes);
        } else if let Some((folder, rel)) = name.split_once('/') {
            pack.extensions.entry(folder.to_string()).or_default().insert(rel.to_string(), bytes);
        }
    }
    pack.extensions.retain(|_, f| f.contains_key("manifest.json"));
    if pack.extensions.is_empty() && pack.effects.is_empty() && pack.presets.is_empty() {
        bail!(tr!("extensions.this_pack_has_nothing_ditto"));
    }
    Ok(pack)
}

// ---------------------------------------------------------------- template files

const EFFECT_README: &str = r#"# Code effect

`effect.wat` is WebAssembly text. Ditto compiles it when you save, so you can
edit it in any text editor. You can also compile Rust, C, Zig or
AssemblyScript to `effect.wasm` and point `manifest.json` at it.

The effect runs in a sandbox with no imports: no files, no network. If it
uses too much CPU or crashes, Ditto bypasses it and shows a warning.

The full reference (every manifest field, limits, a Rust example) is in
Ditto under Extensions › Guide › Code effects.

## ABI v1
- `memory`: exported linear memory.
- `ditto_prepare(sample_rate: f32, max_block: i32) -> i32`: return a pointer to
  a buffer with room for `max_block` f32 samples.
- `ditto_process(n: i32)`: process the first `n` samples of that buffer in place.
- `ditto_params() -> i32` (optional): pointer to one f32 per parameter in
  `manifest.json`, in the same order. Ditto writes them before each block.
- `ditto_latency() -> i32` and `ditto_reset()` (optional).

## Rust
```rust
static mut BUF: [f32; 16384] = [0.0; 16384];
static mut PARAMS: [f32; 16] = [0.0; 16];
#[no_mangle] pub extern "C" fn ditto_prepare(_sr: f32, _max: i32) -> *mut f32 { unsafe { BUF.as_mut_ptr() } }
#[no_mangle] pub extern "C" fn ditto_params() -> *mut f32 { unsafe { PARAMS.as_mut_ptr() } }
#[no_mangle] pub extern "C" fn ditto_process(n: i32) {
    let g = unsafe { 10f32.powf(PARAMS[0] / 20.0) };
    for s in unsafe { &mut BUF[..n as usize] } { *s *= g; }
}
```
Build with `cargo build --release --target wasm32-unknown-unknown` (crate-type `cdylib`).
"#;

const MODULE_HTML: &str = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <link rel="stylesheet" href="/_ditto/sdk.css">
  <script src="/_ditto/sdk.js"></script>
</head>
<body>
  <h1>{{NAME}}</h1>
  <p class="muted">A starter module. Edit index.html and main.js; Ditto reloads the page when you save.</p>
  <div class="card">
    <p>Current preset: <b id="preset">…</b></p>
    <button id="random" class="btn primary">Random preset</button>
    <p class="muted">Also bound to the “Random preset” action, which you can give a hotkey in Settings.</p>
  </div>
  <script src="main.js"></script>
</body>
</html>
"#;

const MODULE_JS: &str = r#"// ditto.call(method, args) talks to the app. What you may call depends on the
// permissions in manifest.json. ditto.on(event, fn) listens for events.
// Every method, event and permission: Extensions › Guide › Modules in Ditto.
async function refresh() {
  const s = await ditto.call('state');
  document.getElementById('preset').textContent = s.presets.find((p) => p.id === s.active_preset)?.name ?? '?';
}

async function randomPreset() {
  const s = await ditto.call('state');
  const others = s.presets.filter((p) => p.id !== s.active_preset);
  if (!others.length) return;
  const p = others[Math.floor(Math.random() * others.length)];
  await ditto.call('voice.select_preset', { id: p.id });
  ditto.toast(`Switched to ${p.name}`);
  refresh();
}

document.getElementById('random').addEventListener('click', randomPreset);
// Hotkey actions declared in manifest.json arrive here.
ditto.on('action', (a) => { if (a.id === 'random' && a.pressed) randomPreset(); });
refresh();
"#;

const THEME_CSS: &str = r#"/* Every color and size in Ditto is a CSS variable. Override any of them.
   Parts of the UI also carry stable data-part attributes, e.g.
   [data-part="fx-tile"], for deeper changes.
   All variables and parts: Extensions › Guide › Themes in Ditto. */
:root {
  --accent: #8FB8DE;
  --accent-ink: #0E1620;
  --bg: #0E1117;
  --surface: #151A22;
  --surface-2: #1B212B;
  --line: #2A3240;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_load_and_register() {
        let dir = tempfile::tempdir().unwrap();
        let mut x = Extensions::open(dir.path().join("extensions"));
        let fx = x.create_template(Kind::Effect, "Warm Gain").unwrap();
        let md = x.create_template(Kind::Module, "Roulette").unwrap();
        let th = x.create_template(Kind::Theme, "Night").unwrap();
        assert_eq!(fx, "warm-gain");
        assert!(x.list.iter().all(|e| e.active()), "{:?}", x.list.iter().map(|e| &e.error).collect::<Vec<_>>());
        let mut reg = EffectRegistry::new();
        assert!(x.register_effects(&mut reg).is_empty());
        let info = reg.info("ext.warm-gain").unwrap();
        assert_eq!(info.params.len(), 2);
        assert!(x.module_file(&md, "").unwrap().ends_with("index.html"));
        assert!(x.module_file(&md, "../state.json").is_none());
        assert!(x.theme_css(&th).unwrap().contains("--accent"));
        assert!(x.allowed(&md, "voice"));
        assert!(!x.allowed(&md, "network"));
    }

    #[test]
    fn unapproved_extensions_stay_off_and_updates_need_reapproval() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("extensions");
        let ext = root.join("spy");
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(ext.join("index.html"), "hi").unwrap();
        let m = |perms: &str| format!(r#"{{"id":"spy","name":"Spy","kind":"module","permissions":[{perms}],"module":{{"entry":"index.html"}}}}"#);
        std::fs::write(ext.join("manifest.json"), m(r#""voice""#)).unwrap();
        let mut x = Extensions::open(root.clone());
        assert!(!x.get("spy").unwrap().active());
        assert!(!x.allowed("spy", "voice"));
        x.approve("spy").unwrap();
        assert!(x.allowed("spy", "voice"));
        // An update asks for more: it switches off until approved again.
        std::fs::write(ext.join("manifest.json"), m(r#""voice","network""#)).unwrap();
        x.scan();
        assert_eq!(x.get("spy").unwrap().new_permissions, vec!["network".to_string()]);
        assert!(!x.allowed("spy", "voice"));
    }

    #[test]
    fn pack_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Extensions::open(dir.path().join("a"));
        let id = a.create_template(Kind::Module, "Shared Thing").unwrap();
        let fx_dir = dir.path().join("fx");
        std::fs::create_dir_all(&fx_dir).unwrap();
        std::fs::write(fx_dir.join("user.cave.json"), r#"{"id":"user.cave","name":"Cave","blocks":[]}"#).unwrap();
        let out = dir.path().join("x.vxpack");
        a.export_pack(&[id.clone()], &[fx_dir.join("user.cave.json")], &out).unwrap();
        let info = Extensions::inspect_pack(&out).unwrap();
        assert_eq!(info.extensions.len(), 1);
        assert_eq!(info.extensions[0].permissions[0].0, "voice");
        assert_eq!(info.effects, vec!["Cave".to_string()]);
        let mut b = Extensions::open(dir.path().join("b"));
        b.install_pack(&out, &dir.path().join("b-fx"), &dir.path().join("b-presets")).unwrap();
        assert!(b.get(&id).unwrap().active());
        assert!(dir.path().join("b-fx/user.cave.json").exists());
    }
}
