//! Media: plays audio from outside Ditto into its own mixer channels.
//!
//! Sources, one at a time:
//! - YouTube through yt-dlp: downloaded to a cache, then played with seeking.
//! - App audio: any running program, captured with Windows process loopback.
//! - (later) web pages in a built-in browser.
//!
//! One queue holds videos and programs. A video moves on to the next item
//! when it ends; a program waits for Next, since there's no way to know when
//! it's done.
//!
//! Two buses: "media" for captured programs (already on your speakers, so
//! off your ears) and "media_yt" for YouTube (on your ears too).

mod adblock;
mod player;
mod tools;
mod yt;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use ditto_engine::drift::{drift_ring, DriftReader};
use ditto_engine::loopback::{self, AudioProgram, Capture};
use ditto_engine::{BusState, Node};
use ditto_host::{ActionInfo, BusInfo, HostRequest, Module, ModuleCtx};
use ditto_strings::tr;
use rtrb::Producer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use player::{Player, Region, StreamReader};
pub use yt::Video;

pub const ID: &str = "media";
const YT_BUS: &str = "media_yt";

/// Ring size: 2 s at 48 kHz, plenty for any source's bursts.
const RING: usize = 96_000;
/// Delay kept in hand against a captured program's clock drift, in ms.
const TARGET_MS: u32 = 40;
/// The download cache's size cap.
const CACHE_CAP: u64 = 500 * 1024 * 1024;
/// How often the playing state goes to the page.
const EMIT_EVERY: Duration = Duration::from_millis(150);

// ------------------------------------------------------------ buses

/// Captured programs: their own clock, so the reader follows it.
struct AppNode {
    reader: DriftReader,
    flush: Arc<AtomicBool>,
}

impl Node for AppNode {
    fn render(&mut self, out: &mut [f32]) -> bool {
        if self.flush.swap(false, Ordering::Relaxed) {
            self.reader.flush();
        }
        self.reader.render(out)
    }
    fn prepare(&mut self, sample_rate: f32) {
        self.reader.set_target((sample_rate as u32 * TARGET_MS / 1000) as usize);
    }
}

/// YouTube: the decoder paces itself to what this node takes.
struct StreamNode {
    reader: StreamReader,
    flush: Arc<AtomicBool>,
}

impl Node for StreamNode {
    fn render(&mut self, out: &mut [f32]) -> bool {
        if self.flush.swap(false, Ordering::Relaxed) {
            self.reader.flush();
        }
        self.reader.render(out)
    }
}

// ------------------------------------------------------------ queue

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Src {
    Youtube { video: Video },
    App { exe: String, name: String, #[serde(default)] path: Option<String> },
    Web { url: String, title: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Item {
    id: u64,
    #[serde(flatten)]
    src: Src,
}

impl Item {
    #[cfg(test)]
    fn title(&self) -> &str {
        match &self.src {
            Src::Youtube { video } => &video.title,
            Src::App { name, .. } => name,
            Src::Web { title, .. } => title,
        }
    }
}

// ------------------------------------------------------------ cue points

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum CueMode {
    /// Jump there and keep playing.
    #[default]
    Jump,
    /// Play to the end point, then stop (the queue moves on if auto-advance is on).
    Once,
    /// Play to the end point and go round again until something else plays.
    Loop,
}

/// A saved spot in one video.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Cue {
    id: u64,
    name: String,
    start: f64,
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    mode: CueMode,
}

impl Cue {
    fn region(&self) -> Option<Region> {
        let end = self.end.filter(|e| *e > self.start + 0.05)?;
        match self.mode {
            CueMode::Jump => None,
            CueMode::Once => Some(Region { start: self.start, end, looped: false }),
            CueMode::Loop => Some(Region { start: self.start, end, looped: true }),
        }
    }
}

/// A video's cues, with the video so a cue can load it from anywhere.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct CueSet {
    video: Video,
    cues: Vec<Cue>,
}

const CUE_ACTION: &str = "media.cue.";

#[derive(Clone, Debug)]
enum Job {
    Loading,
    Ready(PathBuf),
    Failed(String),
}

/// The program being captured, remembered by exe so it survives restarts.
#[derive(Clone)]
struct Target {
    exe: String,
    name: String,
}

/// What's playing now.
enum Now {
    Idle,
    /// A video, playing or waiting for its download.
    Video { item: Option<u64>, video: Video, player: Option<Player>, start: f64, paused: bool },
    /// A program (from the queue or picked directly).
    App { item: Option<u64>, target: Target, paused: bool },
    /// A page in the built-in browser, as its last report described it.
    Web { item: Option<u64>, page: WebPage },
}

/// What the browser page last said it was playing.
#[derive(Clone, Debug, Default)]
struct WebPage {
    url: String,
    title: String,
    has: bool,
    pos: f64,
    dur: Option<f64>,
    paused: bool,
    ended: bool,
}

pub struct Media {
    rate: u32,
    root: Option<PathBuf>,
    loaded: bool,

    // App audio
    app_flush: Arc<AtomicBool>,
    app_writer: Option<Producer<f32>>,
    capture: Option<Capture>,

    // YouTube
    yt_flush: Arc<AtomicBool>,
    yt_writer: Option<Producer<f32>>,

    now: Now,
    /// Where a video was when the engine restarted, to pick it back up.
    resume_at: Option<f64>,

    queue: Vec<Item>,
    auto: bool,
    next_id: u64,

    /// Cue points by video id.
    cues: HashMap<String, CueSet>,
    /// The stop/loop region of the cue that's playing.
    region: Option<Region>,

    jobs: HashMap<String, Job>,
    job_tx: Sender<(String, Result<PathBuf, String>)>,
    job_rx: Receiver<(String, Result<PathBuf, String>)>,

    search_tx: Sender<(u64, Result<Vec<Video>, String>)>,
    search_rx: Receiver<(u64, Result<Vec<Video>, String>)>,
    /// Links being looked up to add to the queue.
    adding: u32,
    add_tx: Sender<(bool, Result<Vec<Video>, String>)>,
    add_rx: Receiver<(bool, Result<Vec<Video>, String>)>,

    /// The built-in browser's process, once it exists.
    web_pid: Option<u32>,
    /// Controls waiting to go to the browser page.
    web_out: Vec<Value>,
    web_playing: bool,

    adblock: Option<Receiver<Result<String, String>>>,
    install: Option<Receiver<tools::Install>>,
    install_state: Value,
    version: Option<String>,

    last_check: Instant,
    last_emit: Instant,
}

impl Default for Media {
    fn default() -> Self {
        Self::new()
    }
}

fn arg_str<'a>(args: &'a Value, k: &str) -> Result<&'a str> {
    args.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("{k} missing"))
}

fn arg_u64(args: &Value, k: &str) -> Result<u64> {
    args.get(k).and_then(Value::as_u64).ok_or_else(|| anyhow!("{k} missing"))
}

impl Media {
    pub fn new() -> Self {
        let (job_tx, job_rx) = channel();
        let (search_tx, search_rx) = channel();
        let (add_tx, add_rx) = channel();
        Self {
            rate: 48_000,
            root: None,
            loaded: false,
            app_flush: Arc::default(),
            app_writer: None,
            capture: None,
            yt_flush: Arc::default(),
            yt_writer: None,
            now: Now::Idle,
            resume_at: None,
            queue: Vec::new(),
            auto: true,
            next_id: 1,
            cues: HashMap::new(),
            region: None,
            jobs: HashMap::new(),
            job_tx,
            job_rx,
            search_tx,
            search_rx,
            adding: 0,
            add_tx,
            add_rx,
            web_pid: None,
            web_out: Vec::new(),
            web_playing: false,
            adblock: None,
            install: None,
            install_state: json!({ "state": "unknown" }),
            version: None,
            last_check: Instant::now(),
            last_emit: Instant::now(),
        }
    }

    // ---------------------------------------------------- setup

    fn tools_dir(&self) -> PathBuf {
        self.root.clone().unwrap_or_default().join("tools")
    }

    fn cache_dir(&self) -> PathBuf {
        self.root.clone().unwrap_or_default().join("media-cache")
    }

    /// Learns the data folder and loads the saved queue, once.
    fn init(&mut self, ctx: &mut ModuleCtx) {
        if self.root.is_none() {
            self.root = Some(ctx.data.root().to_path_buf());
        }
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(q) = ctx.settings.get("queue").cloned() {
            self.queue = serde_json::from_value(q).unwrap_or_default();
        }
        self.auto = ctx.settings.get("auto").and_then(Value::as_bool).unwrap_or(true);
        self.cues = read_cues(ctx.settings);
        let top_cue = self.cues.values().flat_map(|s| s.cues.iter().map(|c| c.id)).max().unwrap_or(0);
        self.next_id = self.queue.iter().map(|i| i.id).max().unwrap_or(0).max(top_cue) + 1;
        let dir = self.tools_dir();
        if tools::ready(&dir) {
            self.install_state = json!({ "state": "ready" });
        } else {
            self.install_state = json!({ "state": "missing" });
        }
    }

    fn save(&self, ctx: &mut ModuleCtx) {
        if !ctx.settings.is_object() {
            *ctx.settings = json!({});
        }
        ctx.settings["queue"] = serde_json::to_value(&self.queue).unwrap_or(Value::Null);
        ctx.settings["auto"] = json!(self.auto);
        ctx.settings["cues"] = serde_json::to_value(&self.cues).unwrap_or(Value::Null);
    }

    fn need_tools(&self) -> Result<PathBuf> {
        let dir = self.tools_dir();
        if !tools::ready(&dir) {
            bail!(tr!("media.get_ytdlp_first"));
        }
        tools::update_if_stale(&dir);
        Ok(dir)
    }

    fn tools_json(&mut self) -> Value {
        let mut v = self.install_state.clone();
        if v["state"] == "ready" {
            if self.version.is_none() {
                self.version = tools::version(&self.tools_dir());
            }
            v["version"] = json!(self.version);
        }
        v
    }

    // ---------------------------------------------------- sources

    /// Stops whatever source is running and gets both writers back.
    fn halt(&mut self) {
        self.region = None;
        // Leaving a page: pause it, or its next report would take back over.
        if matches!(self.now, Now::Web { .. }) {
            self.web_out.push(json!({ "op": "pause" }));
        }
        if let Some(c) = self.capture.take() {
            if let Some(w) = c.stop() {
                self.app_writer = Some(w);
            }
        }
        if let Now::Video { player, .. } = &mut self.now {
            if let Some(p) = player.take() {
                if let Some(w) = p.stop() {
                    self.yt_writer = Some(w);
                }
            }
        }
        self.app_flush.store(true, Ordering::Relaxed);
        self.yt_flush.store(true, Ordering::Relaxed);
    }

    fn stop(&mut self, ctx: &mut ModuleCtx) {
        self.halt();
        self.now = Now::Idle;
        self.emit_state(ctx);
        self.emit_queue(ctx);
    }

    /// Starts capturing the target's current process, if it's running.
    fn attach(&mut self) -> Result<bool> {
        let (pid, name) = match &self.now {
            Now::App { target, paused: false, .. } => (loopback::root_pid_of(&target.exe), target.name.clone()),
            Now::Web { .. } => (self.web_pid, tr!("media.the_browser")),
            _ => return Ok(false),
        };
        let Some(pid) = pid else { return Ok(false) };
        if let Some(c) = self.capture.take() {
            if let Some(w) = c.stop() {
                self.app_writer = Some(w);
            }
        }
        let w = self.app_writer.take().ok_or_else(|| anyhow!(tr!("media.audio_isnt_running")))?;
        self.app_flush.store(true, Ordering::Relaxed);
        match Capture::start(pid, self.rate, w) {
            Ok(c) => {
                self.capture = Some(c);
                Ok(true)
            }
            Err((e, w)) => {
                self.app_writer = Some(w);
                bail!(tr!("media.couldnt_capture_name", name = name, error = format!("{e:#}")))
            }
        }
    }

    fn program_name(exe: &str) -> String {
        let progs = loopback::audio_programs().unwrap_or_default();
        progs.iter().find(|p| p.exe.eq_ignore_ascii_case(exe)).map(|p| p.name.clone()).unwrap_or_else(|| exe.trim_end_matches(".exe").to_string())
    }

    /// Plays a program: from the queue (`item`) or picked directly. From the
    /// queue it may not be running yet; picked directly it must be.
    fn play_app(&mut self, item: Option<u64>, exe: &str, name: Option<String>, ctx: &mut ModuleCtx) -> Result<()> {
        let name = name.unwrap_or_else(|| Self::program_name(exe));
        self.halt();
        self.now = Now::App { item, target: Target { exe: exe.to_string(), name: name.clone() }, paused: false };
        let running = self.attach()?;
        if !running && item.is_none() {
            self.now = Now::Idle;
            bail!(tr!("media.name_isnt_running", name = name));
        }
        self.emit_state(ctx);
        self.emit_queue(ctx);
        Ok(())
    }

    /// Starts a download if the video isn't cached or already coming.
    fn fetch(&mut self, video: &Video) {
        if video.live {
            return;
        }
        if let Some(Job::Loading | Job::Ready(_)) = self.jobs.get(&video.id) {
            return;
        }
        let cache = self.cache_dir();
        if let Ok(f) = yt::cache_file(&cache, &video.id) {
            if f.is_file() {
                self.jobs.insert(video.id.clone(), Job::Ready(f));
                return;
            }
        }
        let Ok(dir) = self.need_tools() else { return };
        self.jobs.insert(video.id.clone(), Job::Loading);
        let tx = self.job_tx.clone();
        let v = video.clone();
        std::thread::spawn(move || {
            let r = yt::download(tools::command(&dir), &v, &cache).map_err(|e| format!("{e:#}"));
            let _ = tx.send((v.id, r));
        });
    }

    fn play_video(&mut self, item: Option<u64>, video: Video, start: f64, ctx: &mut ModuleCtx) -> Result<()> {
        if video.live {
            bail!(tr!("media.live_isnt_supported"));
        }
        self.need_tools()?;
        if matches!(self.jobs.get(&video.id), Some(Job::Failed(_))) {
            self.jobs.remove(&video.id); // try again
        }
        self.halt();
        self.fetch(&video);
        self.now = Now::Video { item, video, player: None, start, paused: false };
        self.start_player_if_ready();
        self.emit_state(ctx);
        self.emit_queue(ctx);
        Ok(())
    }

    /// Starts the waiting video once its file is ready.
    fn start_player_if_ready(&mut self) {
        let Now::Video { video, player, start, paused, .. } = &mut self.now else { return };
        if player.is_some() {
            return;
        }
        let Some(Job::Ready(path)) = self.jobs.get(&video.id) else { return };
        let Some(w) = self.yt_writer.take() else { return };
        yt::touch(path);
        self.yt_flush.store(true, Ordering::Relaxed);
        let mut p = Player::start(path.clone(), self.rate, *start, *paused, video.duration, w, self.yt_flush.clone());
        if self.region.is_some() {
            p.set_region(self.region);
        }
        *player = Some(p);
    }

    fn play_item(&mut self, id: u64, ctx: &mut ModuleCtx) -> Result<()> {
        let item = self.queue.iter().find(|i| i.id == id).cloned().ok_or_else(|| anyhow!(tr!("media.not_in_the_queue")))?;
        match item.src {
            Src::Youtube { video } => self.play_video(Some(id), video, 0.0, ctx),
            Src::App { exe, name, .. } => self.play_app(Some(id), &exe, Some(name), ctx),
            Src::Web { url, title } => {
                self.play_web(Some(id), url, title, ctx);
                Ok(())
            }
        }
    }

    /// Plays a page in the built-in browser: the app opens it, and its sound
    /// is captured from the browser's processes.
    fn play_web(&mut self, item: Option<u64>, url: String, title: String, ctx: &mut ModuleCtx) {
        self.halt();
        self.web_out.clear(); // the new page replaces the old one; don't pause it
        ctx.emit_global("browser:open", json!({ "url": url }));
        self.now = Now::Web { item, page: WebPage { url, title, paused: false, ..Default::default() } };
        let r = self.attach().map(|_| ());
        Self::report(ctx, r);
        self.emit_state(ctx);
        self.emit_queue(ctx);
    }

    /// A report from the browser page. Media starting there takes over from
    /// whatever else was playing.
    fn web_report(&mut self, v: &Value, ctx: &mut ModuleCtx) {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let page = WebPage {
            url: s("url"),
            title: s("title"),
            has: v.get("has").and_then(Value::as_bool).unwrap_or(false),
            pos: v.get("pos").and_then(Value::as_f64).unwrap_or(0.0),
            dur: v.get("dur").and_then(Value::as_f64),
            paused: v.get("paused").and_then(Value::as_bool).unwrap_or(true),
            ended: v.get("ended").and_then(Value::as_bool).unwrap_or(false),
        };
        // Only a page going from quiet to playing takes over, so one still
        // playing while something else is picked doesn't grab it back.
        let playing = page.has && !page.paused;
        let was_playing = std::mem::replace(&mut self.web_playing, playing);
        match &mut self.now {
            Now::Web { page: p, item } => {
                let was_ended = p.ended;
                let item = *item;
                *p = page.clone();
                if page.ended && !was_ended && item.is_some() && self.auto {
                    let r = self.next(ctx);
                    Self::report(ctx, r);
                }
            }
            _ if playing && !was_playing => {
                // Something started playing in the browser by hand.
                self.halt();
                self.now = Now::Web { item: None, page };
                let r = self.attach().map(|_| ());
                Self::report(ctx, r);
                self.emit_queue(ctx);
            }
            _ => {}
        }
    }

    fn current_item(&self) -> Option<u64> {
        match &self.now {
            Now::Video { item, .. } | Now::App { item, .. } | Now::Web { item, .. } => *item,
            Now::Idle => None,
        }
    }

    fn current_index(&self) -> Option<usize> {
        let id = self.current_item()?;
        self.queue.iter().position(|i| i.id == id)
    }

    /// Plays the item after the current one; stops at the end of the queue.
    fn next(&mut self, ctx: &mut ModuleCtx) -> Result<()> {
        let next = match self.current_index() {
            Some(i) => self.queue.get(i + 1),
            None => self.queue.first(),
        };
        match next.map(|i| i.id) {
            Some(id) => self.play_item(id, ctx),
            None => {
                self.stop(ctx);
                Ok(())
            }
        }
    }

    /// Back to the start, or to the previous item if near the start already.
    fn prev(&mut self, ctx: &mut ModuleCtx) -> Result<()> {
        if self.position().is_some_and(|p| p > 3.0) {
            self.seek(0.0);
            return Ok(());
        }
        let prev = self.current_index().and_then(|i| i.checked_sub(1)).and_then(|i| self.queue.get(i)).map(|i| i.id);
        match prev {
            Some(id) => self.play_item(id, ctx),
            None => {
                self.seek(0.0);
                Ok(())
            }
        }
    }

    fn position(&self) -> Option<f64> {
        match &self.now {
            Now::Video { player: Some(p), .. } => Some(p.position()),
            Now::Video { start, .. } => Some(*start),
            Now::Web { page, .. } if page.has => Some(page.pos),
            _ => None,
        }
    }

    /// A seek by hand: ends any cue's stop or loop.
    fn seek(&mut self, secs: f64) {
        self.set_region(None);
        self.seek_raw(secs);
    }

    fn set_region(&mut self, r: Option<Region>) {
        if self.region == r {
            return;
        }
        self.region = r;
        if let Now::Video { player: Some(p), .. } = &mut self.now {
            p.set_region(r);
        }
    }

    fn seek_raw(&mut self, secs: f64) {
        if let Now::Web { page, .. } = &mut self.now {
            page.pos = secs.max(0.0);
            self.web_control(json!({ "op": "seek", "value": secs.max(0.0) }));
            return;
        }
        if let Now::Video { player, start, .. } = &mut self.now {
            match player {
                Some(p) => p.seek(secs),
                None => *start = secs.max(0.0),
            }
        }
    }

    /// Queues a play/pause/seek for the browser page (sent on the next tick).
    fn web_control(&mut self, v: Value) {
        self.web_out.push(v);
    }

    fn set_paused(&mut self, p: bool) {
        match &mut self.now {
            Now::Web { page, .. } => {
                page.paused = p;
                self.web_out.push(json!({ "op": if p { "pause" } else { "play" } }));
            }
            Now::Video { player, paused, .. } => {
                *paused = p;
                if let Some(pl) = player {
                    pl.set_paused(p);
                }
            }
            Now::App { paused, .. } => {
                *paused = p;
                if p {
                    if let Some(c) = self.capture.take() {
                        if let Some(w) = c.stop() {
                            self.app_writer = Some(w);
                        }
                    }
                    self.app_flush.store(true, Ordering::Relaxed);
                } else {
                    let _ = self.attach();
                }
            }
            Now::Idle => {}
        }
    }

    fn is_paused(&self) -> bool {
        match &self.now {
            Now::Video { paused, .. } | Now::App { paused, .. } => *paused,
            Now::Web { page, .. } => page.paused,
            Now::Idle => true,
        }
    }

    // ---------------------------------------------------- queue edits

    fn add(&mut self, src: Src, at: Option<usize>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let item = Item { id, src };
        match at {
            Some(i) if i <= self.queue.len() => self.queue.insert(i, item),
            _ => self.queue.push(item),
        }
        id
    }

    /// Adds looked-up videos. `next` puts them right after the current item.
    fn add_videos(&mut self, videos: Vec<Video>, next: bool) -> Vec<u64> {
        let mut at = if next { Some(self.current_index().map_or(0, |i| i + 1)) } else { None };
        videos
            .into_iter()
            .map(|v| {
                let id = self.add(Src::Youtube { video: v }, at);
                at = at.map(|i| i + 1);
                id
            })
            .collect()
    }

    /// Downloads the current and next videos ahead of time: yt-dlp takes
    /// several seconds before any audio arrives.
    fn prefetch(&mut self) {
        if !tools::ready(&self.tools_dir()) {
            return;
        }
        let from = self.current_index().map_or(0, |i| i + 1);
        let next = self.queue.iter().skip(from).find_map(|i| match &i.src {
            Src::Youtube { video } if !video.live => Some(video.clone()),
            _ => None,
        });
        if let Some(v) = next {
            if !matches!(self.jobs.get(&v.id), Some(Job::Failed(_))) {
                self.fetch(&v);
            }
        }
    }

    // ---------------------------------------------------- state for the page

    fn state(&self) -> Value {
        match &self.now {
            Now::Idle => json!({ "source": null, "paused": true }),
            Now::Video { item, video, player, start, paused } => {
                let (pos, dur) = match player {
                    Some(p) => (p.position(), p.status.duration().or(video.duration)),
                    None => (*start, video.duration),
                };
                let failed = match self.jobs.get(&video.id) {
                    Some(Job::Failed(e)) => Some(e.clone()),
                    _ => player.as_ref().and_then(Player::error),
                };
                json!({
                    "source": "youtube", "item": item, "title": video.title, "sub": video.channel, "url": video.url,
                    "pos": pos, "dur": dur, "paused": paused, "loading": player.is_none() && failed.is_none(), "error": failed,
                    "video": video.id, "region": self.region.map(|r| json!({ "start": r.start, "end": r.end, "loop": r.looped })),
                })
            }
            Now::Web { item, page } => {
                let level = self.capture.as_ref().map_or(0.0, |c| c.status.take_peak());
                json!({
                    "source": "web", "item": item, "title": if page.title.is_empty() { &page.url } else { &page.title }, "sub": host_of(&page.url), "url": page.url,
                    "pos": page.pos, "dur": page.dur, "paused": page.paused, "has": page.has, "running": self.capture.is_some(), "level": level,
                })
            }
            Now::App { item, target, paused } => {
                let level = self.capture.as_ref().map_or(0.0, |c| c.status.take_peak());
                json!({ "source": "app", "item": item, "title": target.name, "exe": target.exe, "running": self.capture.is_some(), "level": level, "paused": paused })
            }
        }
    }

    fn queue_json(&self) -> Value {
        let items: Vec<Value> = self
            .queue
            .iter()
            .map(|i| match &i.src {
                Src::Youtube { video } => {
                    let status = if video.live {
                        "live"
                    } else {
                        match self.jobs.get(&video.id) {
                            Some(Job::Ready(_)) => "ready",
                            Some(Job::Loading) => "loading",
                            Some(Job::Failed(_)) => "failed",
                            None => "",
                        }
                    };
                    json!({ "id": i.id, "kind": "youtube", "title": video.title, "sub": video.channel, "duration": video.duration, "url": video.url, "status": status })
                }
                Src::App { exe, name, path } => json!({ "id": i.id, "kind": "app", "title": name, "sub": exe, "exe": exe, "canLaunch": path.is_some() }),
                Src::Web { url, title } => json!({ "id": i.id, "kind": "web", "title": title, "sub": host_of(url), "url": url }),
            })
            .collect();
        json!({ "items": items, "current": self.current_item(), "auto": self.auto, "adding": self.adding })
    }

    fn emit_state(&mut self, ctx: &mut ModuleCtx) {
        let s = self.state();
        ctx.emit("state", s);
        self.last_emit = Instant::now();
    }

    fn emit_queue(&mut self, ctx: &mut ModuleCtx) {
        let q = self.queue_json();
        ctx.emit("queue", q);
    }

    fn report(ctx: &mut ModuleCtx, r: Result<()>) {
        if let Err(e) = r {
            ctx.toast(e.to_string());
        }
    }

    // ---------------------------------------------------- background results

    fn poll(&mut self, ctx: &mut ModuleCtx) {
        if let Some(rx) = &self.install {
            loop {
                match rx.try_recv() {
                    Ok(tools::Install::Progress { done, total }) => {
                        self.install_state = json!({ "state": "installing", "done": done, "total": total });
                        let v = self.install_state.clone();
                        ctx.emit("tools", v);
                    }
                    Ok(tools::Install::Done(r)) => {
                        self.install = None;
                        match r {
                            Ok(ver) => {
                                self.version = Some(ver);
                                self.install_state = json!({ "state": "ready" });
                            }
                            Err(e) => {
                                ctx.toast(tr!("media.couldnt_get_ytdlp_error", error = e.clone()));
                                self.install_state = json!({ "state": "missing", "error": e });
                            }
                        }
                        let v = self.tools_json();
                        ctx.emit("tools", v);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.install = None;
                        break;
                    }
                }
            }
        }
        if let Some(rx) = &self.adblock {
            if let Ok(r) = rx.try_recv() {
                self.adblock = None;
                match r {
                    Ok(_) => ctx.emit_global("browser:restart", Value::Null),
                    Err(e) => ctx.toast(tr!("media.couldnt_get_the_ad_blocker_error", error = e)),
                }
                let v = self.adblock_json();
                ctx.emit("adblock", v);
            }
        }
        while let Ok((token, r)) = self.search_rx.try_recv() {
            match r {
                Ok(list) => ctx.emit("search", json!({ "token": token, "results": list })),
                Err(e) => ctx.emit("search", json!({ "token": token, "error": e })),
            }
        }
        let mut queue_changed = false;
        while let Ok((next, r)) = self.add_rx.try_recv() {
            self.adding = self.adding.saturating_sub(1);
            queue_changed = true;
            match r {
                Ok(list) if !list.is_empty() => {
                    let n = list.len();
                    self.add_videos(list, next);
                    ctx.toast(tr!("media.added_count", count = n));
                }
                Ok(_) => ctx.toast(tr!("media.no_videos_there")),
                Err(e) => ctx.toast(e),
            }
            self.save(ctx);
        }
        while let Ok((id, r)) = self.job_rx.try_recv() {
            queue_changed = true;
            match r {
                Ok(path) => {
                    self.jobs.insert(id, Job::Ready(path));
                    yt::prune(&self.cache_dir(), CACHE_CAP, &self.jobs_in_use());
                }
                Err(e) => {
                    let waiting = matches!(&self.now, Now::Video { video, player: None, .. } if video.id == id);
                    if waiting {
                        ctx.toast(tr!("media.couldnt_load_video_error", error = e.clone()));
                    }
                    self.jobs.insert(id, Job::Failed(e));
                }
            }
            self.start_player_if_ready();
            self.emit_state(ctx);
        }
        // Cached files deleted by pruning are no longer ready.
        if queue_changed {
            let gone: Vec<String> = self.jobs.iter().filter(|(_, j)| matches!(j, Job::Ready(p) if !p.is_file())).map(|(k, _)| k.clone()).collect();
            for k in gone {
                self.jobs.remove(&k);
            }
            self.emit_queue(ctx);
        }
    }

    /// Files the queue's current and next videos use: kept when pruning.
    fn jobs_in_use(&self) -> Vec<PathBuf> {
        let cache = self.cache_dir();
        let from = self.current_index().unwrap_or(0);
        self.queue.iter().skip(from).take(3).filter_map(|i| match &i.src {
            Src::Youtube { video } => yt::cache_file(&cache, &video.id).ok(),
            _ => None,
        })
        .chain(match &self.now {
            Now::Video { video, .. } => yt::cache_file(&cache, &video.id).ok(),
            _ => None,
        })
        .collect()
    }

    fn search(&mut self, q: String, token: u64) -> Result<()> {
        let dir = self.need_tools()?;
        let tx = self.search_tx.clone();
        std::thread::spawn(move || {
            let r = yt::search(tools::command(&dir), &q, yt::SEARCH_COUNT).map_err(|e| format!("{e:#}"));
            let _ = tx.send((token, r));
        });
        Ok(())
    }

    /// Looks up a link (or search words: the top result) and queues it.
    fn add_link(&mut self, q: String, next: bool) -> Result<()> {
        let dir = self.need_tools()?;
        let tx = self.add_tx.clone();
        self.adding += 1;
        std::thread::spawn(move || {
            let n = if yt::looks_like_url(&q) { yt::SEARCH_COUNT } else { 1 };
            let r = yt::search(tools::command(&dir), &q, n).map_err(|e| format!("{e:#}"));
            let _ = tx.send((next, r));
        });
        Ok(())
    }

    fn find_cue(&self, id: u64) -> Option<(Video, Cue)> {
        self.cues.values().find_map(|s| s.cues.iter().find(|c| c.id == id).map(|c| (s.video.clone(), c.clone())))
    }

    fn current_video(&self) -> Option<&Video> {
        match &self.now {
            Now::Video { video, .. } => Some(video),
            _ => None,
        }
    }

    /// Plays a cue: jumps there in the playing video, or loads its video.
    fn fire_cue(&mut self, id: u64, ctx: &mut ModuleCtx) -> Result<()> {
        let (video, cue) = self.find_cue(id).ok_or_else(|| anyhow!(tr!("media.that_cue_is_gone")))?;
        let region = cue.region();
        if self.current_video().is_some_and(|v| v.id == video.id) {
            self.set_region(region);
            self.seek_raw(cue.start);
            if self.is_paused() {
                self.set_paused(false);
            }
        } else {
            // Its video: from the queue if it's there, else right after the current item.
            let item = match self.queue.iter().find(|i| matches!(&i.src, Src::Youtube { video: v } if v.id == video.id)) {
                Some(i) => i.id,
                None => {
                    let id = self.add_videos(vec![video.clone()], true)[0];
                    self.save(ctx);
                    id
                }
            };
            self.play_video(Some(item), video, cue.start, ctx)?;
            self.region = region;
            if let Now::Video { player: Some(p), .. } = &mut self.now {
                p.set_region(region);
            }
        }
        self.emit_state(ctx);
        Ok(())
    }

    fn cues_json(&self) -> Value {
        let Some(v) = self.current_video() else { return json!({ "video": null, "cues": [] }) };
        let cues = self.cues.get(&v.id).map(|s| s.cues.clone()).unwrap_or_default();
        json!({ "video": v.id, "cues": cues })
    }

    fn cues_changed(&mut self, ctx: &mut ModuleCtx) {
        self.cues.retain(|_, s| !s.cues.is_empty());
        self.save(ctx);
        ctx.request(HostRequest::RefreshActions);
        let c = self.cues_json();
        ctx.emit("cues", c);
    }

    /// Adds a cue at the playing position of the playing video.
    fn add_cue(&mut self, ctx: &mut ModuleCtx) -> Result<Value> {
        let video = self.current_video().cloned().ok_or_else(|| anyhow!(tr!("media.play_a_video_first")))?;
        let pos = (self.position().unwrap_or(0.0) * 10.0).round() / 10.0;
        let id = self.next_id;
        self.next_id += 1;
        let set = self.cues.entry(video.id.clone()).or_insert_with(|| CueSet { video, cues: Vec::new() });
        let name = tr!("media.cue_n", n = set.cues.len() + 1);
        set.cues.push(Cue { id, name, start: pos, end: None, mode: CueMode::Jump });
        set.cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        self.cues_changed(ctx);
        Ok(json!({ "id": id }))
    }

    fn update_cue(&mut self, id: u64, patch: &Value, ctx: &mut ModuleCtx) -> Result<()> {
        let cue = self.cues.values_mut().find_map(|s| s.cues.iter_mut().find(|c| c.id == id)).ok_or_else(|| anyhow!(tr!("media.that_cue_is_gone")))?;
        if let Some(n) = patch.get("name").and_then(Value::as_str) {
            let n = n.trim();
            if !n.is_empty() {
                cue.name = n.chars().take(60).collect();
            }
        }
        if let Some(s) = patch.get("start").and_then(Value::as_f64) {
            cue.start = s.max(0.0);
        }
        if let Some(e) = patch.get("end") {
            cue.end = e.as_f64().filter(|e| *e > cue.start);
        }
        if let Some(m) = patch.get("mode") {
            cue.mode = serde_json::from_value(m.clone())?;
        }
        if cue.end.is_some_and(|e| e <= cue.start) {
            cue.end = None;
        }
        for s in self.cues.values_mut() {
            s.cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        }
        self.cues_changed(ctx);
        Ok(())
    }

    fn delete_cue(&mut self, id: u64, ctx: &mut ModuleCtx) {
        for s in self.cues.values_mut() {
            s.cues.retain(|c| c.id != id);
        }
        self.cues_changed(ctx);
    }

    fn adblock_json(&self) -> Value {
        let root = self.root.clone().unwrap_or_default();
        json!({ "on": adblock::enabled(&root), "busy": self.adblock.is_some() })
    }

    fn launch(&self, id: u64) -> Result<()> {
        let item = self.queue.iter().find(|i| i.id == id).ok_or_else(|| anyhow!(tr!("media.not_in_the_queue")))?;
        let Src::App { path: Some(path), name, .. } = &item.src else { bail!(tr!("media.cant_launch_that")) };
        if !Path::new(path).is_file() {
            bail!(tr!("media.name_isnt_installed_there", name = name.clone()));
        }
        std::process::Command::new(path).spawn().map_err(|e| anyhow!(tr!("media.couldnt_start_name_error", name = name.clone(), error = e)))?;
        Ok(())
    }
}

impl Module for Media {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        "Media"
    }

    fn actions(&self, settings: &Value) -> Vec<ActionInfo> {
        let mut cues: Vec<(String, Cue)> = read_cues(settings).into_values().flat_map(|s| s.cues.into_iter().map(move |c| (s.video.title.clone(), c))).collect();
        cues.sort_by_key(|(_, c)| c.id);
        let cue_actions = cues.into_iter().map(|(title, c)| ActionInfo::new(ID, &format!("{CUE_ACTION}{}", c.id), &tr!("media.action_cue", name = c.name, title = title), false));
        let mut v = vec![
            ActionInfo::new(ID, "media.play_pause", &tr!("media.action_play_pause"), false),
            ActionInfo::new(ID, "media.next", &tr!("media.action_next"), false),
            ActionInfo::new(ID, "media.prev", &tr!("media.action_prev"), false),
            ActionInfo::new(ID, "media.back", &tr!("media.action_back"), false),
            ActionInfo::new(ID, "media.forward", &tr!("media.action_forward"), false),
            ActionInfo::new(ID, "media.stop", &tr!("media.action_stop"), false),
        ];
        v.extend(cue_actions);
        v
    }

    fn buses(&mut self) -> Vec<(BusInfo, Box<dyn Node>)> {
        // Fresh rings each engine start: whatever runs on the old ones stops,
        // and a video picks up again where it was.
        self.resume_at = self.position();
        if let Some(c) = self.capture.take() {
            drop(c);
        }
        if let Now::Video { player, start, .. } = &mut self.now {
            if let Some(p) = player.take() {
                *start = p.position();
                drop(p);
            }
        }
        let (atx, arx) = drift_ring(RING);
        let (ytx, yrx) = drift_ring(RING);
        self.app_writer = Some(atx);
        self.yt_writer = Some(ytx);
        self.app_flush = Arc::default();
        self.yt_flush = Arc::default();
        let app = AppNode { reader: DriftReader::new(arx, (self.rate * TARGET_MS / 1000) as usize), flush: self.app_flush.clone() };
        let yt = StreamNode { reader: StreamReader::new(yrx), flush: self.yt_flush.clone() };
        vec![
            // Off your ears by default: a captured program already plays on your speakers.
            (BusInfo { id: ID.into(), name: tr!("media.bus_media"), default: BusState { gain_db: 0.0, mute: false, to_mic: true, to_ear: false, to_voc: false } }, Box::new(app)),
            (BusInfo { id: YT_BUS.into(), name: tr!("media.bus_youtube"), default: BusState { gain_db: -6.0, mute: false, to_mic: true, to_ear: true, to_voc: false } }, Box::new(yt)),
        ]
    }

    fn on_engine_started(&mut self, sample_rate: u32) {
        self.rate = sample_rate;
        let _ = self.attach();
        self.start_player_if_ready();
    }

    fn on_action(&mut self, action: &str, pressed: bool, ctx: &mut ModuleCtx) {
        if !pressed {
            return;
        }
        self.init(ctx);
        let r = match action {
            "media.play_pause" => {
                if matches!(self.now, Now::Idle) {
                    self.next(ctx)
                } else {
                    let p = !self.is_paused();
                    self.set_paused(p);
                    Ok(())
                }
            }
            "media.next" => self.next(ctx),
            "media.prev" => self.prev(ctx),
            "media.back" => {
                if let Some(p) = self.position() {
                    self.seek(p - 10.0);
                }
                Ok(())
            }
            "media.forward" => {
                if let Some(p) = self.position() {
                    self.seek(p + 10.0);
                }
                Ok(())
            }
            "media.stop" => {
                self.stop(ctx);
                Ok(())
            }
            a => match a.strip_prefix(CUE_ACTION).and_then(|n| n.parse().ok()) {
                Some(id) => self.fire_cue(id, ctx),
                None => Ok(()),
            },
        };
        Self::report(ctx, r);
        self.emit_state(ctx);
    }

    fn call(&mut self, cmd: &str, args: Value, ctx: &mut ModuleCtx) -> Result<Value> {
        self.init(ctx);
        Ok(match cmd {
            // App audio
            "programs" => {
                let list: Vec<AudioProgram> = loopback::audio_programs()?;
                let capturing = match &self.now {
                    Now::App { target, .. } => Some(target.exe.clone()),
                    _ => None,
                };
                json!({ "programs": list, "capturing": capturing })
            }
            "capture" => {
                let exe = arg_str(&args, "exe")?.to_string();
                self.play_app(None, &exe, None, ctx)?;
                self.state()
            }

            // yt-dlp
            "tools" => self.tools_json(),
            "install_tools" => {
                if self.install.is_none() {
                    self.install = Some(tools::install(self.tools_dir()));
                    self.install_state = json!({ "state": "installing", "done": 0, "total": 0 });
                }
                self.install_state.clone()
            }
            "search" => {
                let q = arg_str(&args, "q")?.to_string();
                let token = arg_u64(&args, "token")?;
                self.search(q, token)?;
                Value::Null
            }
            "play_video" => {
                let video: Video = serde_json::from_value(args.get("video").cloned().unwrap_or(Value::Null))?;
                // Played straight from search: it goes into the queue after the current item.
                let id = self.add_videos(vec![video.clone()], true)[0];
                self.save(ctx);
                self.play_video(Some(id), video, 0.0, ctx)?;
                self.state()
            }

            // Queue
            "queue" => self.queue_json(),
            "add" => {
                let videos: Vec<Video> = serde_json::from_value(args.get("videos").cloned().unwrap_or(Value::Null))?;
                let next = args.get("next").and_then(Value::as_bool).unwrap_or(false);
                self.add_videos(videos, next);
                self.save(ctx);
                self.prefetch();
                self.emit_queue(ctx);
                self.queue_json()
            }
            "add_link" => {
                let q = arg_str(&args, "q")?.to_string();
                let next = args.get("next").and_then(Value::as_bool).unwrap_or(false);
                self.add_link(q, next)?;
                self.emit_queue(ctx);
                Value::Null
            }
            "add_app" => {
                let exe = arg_str(&args, "exe")?.to_string();
                let name = args.get("name").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| Self::program_name(&exe));
                let path = args.get("path").and_then(Value::as_str).map(str::to_string);
                let at = args.get("at").and_then(Value::as_u64).map(|i| i as usize);
                let id = self.add(Src::App { exe, name, path }, at);
                self.save(ctx);
                if args.get("play").and_then(Value::as_bool) == Some(true) {
                    self.play_item(id, ctx)?;
                }
                self.emit_queue(ctx);
                self.queue_json()
            }
            "remove" => {
                let id = arg_u64(&args, "id")?;
                if self.current_item() == Some(id) {
                    self.stop(ctx);
                }
                self.queue.retain(|i| i.id != id);
                self.save(ctx);
                self.emit_queue(ctx);
                self.queue_json()
            }
            "move" => {
                let id = arg_u64(&args, "id")?;
                let to = arg_u64(&args, "to")? as usize;
                if let Some(from) = self.queue.iter().position(|i| i.id == id) {
                    let item = self.queue.remove(from);
                    let to = to.min(self.queue.len());
                    self.queue.insert(to, item);
                }
                self.save(ctx);
                self.prefetch();
                self.emit_queue(ctx);
                self.queue_json()
            }
            "clear" => {
                let keep = self.current_item();
                self.queue.retain(|i| Some(i.id) == keep);
                self.save(ctx);
                self.emit_queue(ctx);
                self.queue_json()
            }
            "set_auto" => {
                self.auto = args.get("on").and_then(Value::as_bool).unwrap_or(true);
                self.save(ctx);
                self.emit_queue(ctx);
                self.queue_json()
            }
            "launch" => {
                self.launch(arg_u64(&args, "id")?)?;
                Value::Null
            }

            // Transport
            "play" => {
                self.play_item(arg_u64(&args, "id")?, ctx)?;
                self.state()
            }
            "pause" => {
                let p = args.get("paused").and_then(Value::as_bool).unwrap_or(!self.is_paused());
                if matches!(self.now, Now::Idle) && !p {
                    self.next(ctx)?;
                } else {
                    self.set_paused(p);
                }
                self.emit_state(ctx);
                self.state()
            }
            "seek" => {
                let s = args.get("secs").and_then(Value::as_f64).ok_or_else(|| anyhow!("secs missing"))?;
                self.seek(s);
                self.emit_state(ctx);
                self.state()
            }
            "skip" => {
                let d = args.get("secs").and_then(Value::as_f64).unwrap_or(10.0);
                if let Some(p) = self.position() {
                    self.seek(p + d);
                }
                self.emit_state(ctx);
                self.state()
            }
            "next" => {
                self.next(ctx)?;
                self.state()
            }
            "prev" => {
                self.prev(ctx)?;
                self.state()
            }
            "stop" => {
                self.stop(ctx);
                Value::Null
            }
            "status" => self.state(),

            // The built-in browser (the app reports these)
            "web_pid" => {
                self.web_pid = args.get("pid").and_then(Value::as_u64).map(|p| p as u32);
                if matches!(self.now, Now::Web { .. }) {
                    let r = self.attach().map(|_| ());
                    Self::report(ctx, r);
                }
                Value::Null
            }
            "web_report" => {
                self.web_report(&args, ctx);
                Value::Null
            }
            "add_web" => {
                let url = arg_str(&args, "url")?.to_string();
                let title = args.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).map(str::to_string).unwrap_or_else(|| host_of(&url));
                self.add(Src::Web { url, title }, None);
                self.save(ctx);
                self.emit_queue(ctx);
                self.queue_json()
            }
            "play_web" => {
                let url = arg_str(&args, "url")?.to_string();
                let title = args.get("title").and_then(Value::as_str).unwrap_or_default().to_string();
                self.play_web(None, url, title, ctx);
                self.state()
            }
            "adblock" => self.adblock_json(),
            "set_adblock" => {
                let root = self.root.clone().unwrap_or_default();
                let on = args.get("on").and_then(Value::as_bool) == Some(true);
                adblock::set_enabled(&root, on);
                if on && !adblock::installed(&root) {
                    if self.adblock.is_none() {
                        self.adblock = Some(adblock::install(root));
                    }
                } else {
                    ctx.emit_global("browser:restart", Value::Null);
                }
                self.adblock_json()
            }
            "browser_prefs" => json!({ "forget": ctx.settings.get("forget_signins").and_then(Value::as_bool).unwrap_or(false) }),
            "set_forget" => {
                let on = args.get("on").and_then(Value::as_bool).unwrap_or(false);
                if !ctx.settings.is_object() {
                    *ctx.settings = json!({});
                }
                ctx.settings["forget_signins"] = json!(on);
                json!({ "forget": on })
            }

            // Cue points
            "cues" => self.cues_json(),
            "add_cue" => self.add_cue(ctx)?,
            "update_cue" => {
                let id = arg_u64(&args, "id")?;
                self.update_cue(id, args.get("patch").unwrap_or(&Value::Null), ctx)?;
                self.cues_json()
            }
            "delete_cue" => {
                self.delete_cue(arg_u64(&args, "id")?, ctx);
                self.cues_json()
            }
            "fire_cue" => {
                self.fire_cue(arg_u64(&args, "id")?, ctx)?;
                self.state()
            }
            other => bail!(tr!("media.unknown_command_other", other = other)),
        })
    }

    fn tick(&mut self, ctx: &mut ModuleCtx) {
        self.init(ctx);
        self.poll(ctx);
        for v in std::mem::take(&mut self.web_out) {
            ctx.emit_global("browser:control", v);
        }

        // A video that finished moves the queue on (or stops).
        let ended = matches!(&self.now, Now::Video { player: Some(p), paused: false, .. } if p.ended());
        if ended {
            let err = match &self.now {
                Now::Video { player: Some(p), .. } => p.error(),
                _ => None,
            };
            if let Some(e) = err {
                ctx.toast(tr!("media.couldnt_play_error", error = e));
            }
            let r = if self.auto && err_free(&self.now) {
                self.next(ctx)
            } else {
                self.stop(ctx);
                Ok(())
            };
            Self::report(ctx, r);
        }

        // Once a second: follow a captured program that closed or came back,
        // and keep the next video downloading.
        if self.last_check.elapsed() >= Duration::from_secs(1) {
            self.last_check = Instant::now();
            if let Now::App { target, paused: false, .. } = &self.now {
                let now = loopback::root_pid_of(&target.exe);
                let current = self.capture.as_ref().map(|c| c.pid);
                let dead = self.capture.as_ref().is_some_and(|c| c.finished());
                if now != current || dead {
                    if let Some(c) = self.capture.take() {
                        if let Some(w) = c.stop() {
                            self.app_writer = Some(w);
                        }
                    }
                    if now.is_some() {
                        let r = self.attach().map(|_| ());
                        Self::report(ctx, r);
                    }
                    self.emit_state(ctx);
                }
            }
            self.prefetch();
        }
        if !matches!(self.now, Now::Idle) && self.last_emit.elapsed() >= EMIT_EVERY {
            self.emit_state(ctx);
        }
    }
}

/// "https://www.example.com/x" -> "example.com".
fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.trim_start_matches("www.").to_string()
}

fn read_cues(settings: &Value) -> HashMap<String, CueSet> {
    settings.get("cues").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// False if the playing video stopped on an error (don't race through the queue).
fn err_free(now: &Now) -> bool {
    !matches!(now, Now::Video { player: Some(p), .. } if p.error().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vid(id: &str) -> Video {
        Video { id: id.into(), url: format!("https://www.youtube.com/watch?v={id}"), title: id.into(), channel: String::new(), duration: Some(60.0), live: false }
    }

    #[test]
    fn queue_round_trips_through_settings() {
        let mut m = Media::new();
        m.add_videos(vec![vid("a"), vid("b")], false);
        m.add(Src::App { exe: "Spotify.exe".into(), name: "Spotify".into(), path: None }, None);
        let v = serde_json::to_value(&m.queue).unwrap();
        assert_eq!(v[0]["kind"], "youtube");
        assert_eq!(v[2]["kind"], "app");
        let back: Vec<Item> = serde_json::from_value(v).unwrap();
        assert_eq!(back, m.queue);
    }

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://www.example.com/a?b"), "example.com");
        assert_eq!(host_of("soundcloud.com"), "soundcloud.com");
    }

    #[test]
    fn cue_regions() {
        let mut c = Cue { id: 1, name: "a".into(), start: 10.0, end: None, mode: CueMode::Loop };
        assert_eq!(c.region(), None);
        c.end = Some(12.0);
        assert_eq!(c.region(), Some(Region { start: 10.0, end: 12.0, looped: true }));
        c.mode = CueMode::Once;
        assert!(!c.region().unwrap().looped);
        c.mode = CueMode::Jump;
        assert_eq!(c.region(), None);
    }

    #[test]
    fn cue_actions_come_from_settings() {
        let m = Media::new();
        let settings = json!({ "cues": { "abc": { "video": vid("abc"), "cues": [{ "id": 7, "name": "Drop", "start": 5.0, "end": null, "mode": "jump" }] } } });
        let a = m.actions(&settings);
        assert!(a.iter().any(|a| a.id == "media.cue.7"));
    }

    #[test]
    fn add_next_goes_after_current() {
        let mut m = Media::new();
        let ids = m.add_videos(vec![vid("a"), vid("b"), vid("c")], false);
        m.now = Now::Video { item: Some(ids[0]), video: vid("a"), player: None, start: 0.0, paused: false };
        m.add_videos(vec![vid("x"), vid("y")], true);
        let titles: Vec<&str> = m.queue.iter().map(Item::title).collect();
        assert_eq!(titles, ["a", "x", "y", "b", "c"]);
    }
}

/// End to end against real YouTube (needs the internet, so it's ignored):
/// installs the tools into a temp folder, searches, downloads the top result
/// and plays two seconds of it. `cargo test -p ditto-modules real_youtube -- --ignored --nocapture`
#[cfg(test)]
mod live_tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    #[ignore]
    fn real_youtube() {
        let dir = tempfile::tempdir().unwrap();
        let tools_dir = dir.path().join("tools");
        let rx = tools::install(tools_dir.clone());
        loop {
            if let tools::Install::Done(r) = rx.recv().unwrap() {
                println!("yt-dlp {}", r.unwrap());
                break;
            }
        }
        let t = Instant::now();
        let found = yt::search(tools::command(&tools_dir), "big buck bunny trailer", 5).unwrap();
        println!("search: {} results in {:.1?}", found.len(), t.elapsed());
        let v = found.iter().find(|v| !v.live && v.duration.is_some_and(|d| d < 600.0)).expect("a short video").clone();
        println!("picked {:?} ({:?} s)", v.title, v.duration);
        let t = Instant::now();
        let path = yt::download(tools::command(&tools_dir), &v, &dir.path().join("cache")).unwrap();
        println!("download: {} KB in {:.1?}", std::fs::metadata(&path).unwrap().len() / 1024, t.elapsed());

        let (tx, rx) = RingBuffer::new(RING);
        let flush = Arc::new(AtomicBool::new(false));
        let mut p = Player::start(path, 48_000, 0.0, false, v.duration, tx, flush.clone());
        let mut reader = StreamReader::new(rx);
        let mut out = vec![0.0f32; 480];
        let mut peak = 0.0f32;
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(2) {
            if flush.swap(false, Ordering::Relaxed) {
                reader.flush();
            }
            out.iter_mut().for_each(|o| *o = 0.0);
            reader.render(&mut out);
            peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
            std::thread::sleep(Duration::from_millis(10));
        }
        p.seek(30.0);
        // Keep the "audio thread" running so the old audio drains.
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(300) {
            if flush.swap(false, Ordering::Relaxed) {
                reader.flush();
            }
            reader.render(&mut out);
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("pos after 2 s: ~2; after seek: {:.2}; peak {peak:.3}; dur {:?}", p.position(), p.status.duration());
        assert!(p.error().is_none(), "{:?}", p.error());
        assert!(peak > 0.01, "silent");
        assert!((29.9..31.0).contains(&p.position()), "seek didn't land");
    }
}
