//! Speech recognition service: a worker thread that owns the whisper model.
//!
//! The model is loaded on the first job and unloaded after a minute and a
//! half of no work, so nothing sits in memory while you're gaming.
//! Models are downloaded on request into `<data>/models/whisper`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::audio;
use ditto_strings::tr;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ModelInfo {
    pub name: &'static str,
    pub size_mb: u32,
}

impl ModelInfo {
    /// A one-line description for the model list.
    pub fn note(&self) -> String {
        match self.name {
            "tiny.en" => tr!("library.model_note_tiny"),
            "base.en" => tr!("library.model_note_base"),
            _ => tr!("library.model_note_small"),
        }
    }
}

/// English-only whisper models, smallest first.
pub const MODELS: &[ModelInfo] = &[
    ModelInfo { name: "tiny.en", size_mb: 75 },
    ModelInfo { name: "base.en", size_mb: 142 },
    ModelInfo { name: "small.en", size_mb: 466 },
];

pub fn model_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("ggml-{name}.bin"))
}

pub fn model_url(name: &str) -> String {
    format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin")
}

pub struct Job {
    pub key: String,
    /// Mono audio at `rate`.
    pub samples: Vec<f32>,
    pub rate: u32,
    pub prompt: Option<String>,
}

pub struct Done {
    pub key: String,
    pub text: Result<String>,
}

enum Msg {
    Job(Job, PathBuf),
}

/// Handle to the worker thread.
pub struct Speech {
    tx: Sender<Msg>,
    rx: Receiver<Done>,
    pending: usize,
}

impl Default for Speech {
    fn default() -> Self {
        Self::new()
    }
}

impl Speech {
    pub fn new() -> Self {
        let (tx, jobs) = channel::<Msg>();
        let (done_tx, rx) = channel();
        std::thread::Builder::new()
            .name("ditto-speech".into())
            .spawn(move || worker(jobs, done_tx))
            .expect("speech thread");
        Self { tx, rx, pending: 0 }
    }

    pub fn submit(&mut self, job: Job, model: PathBuf) {
        if self.tx.send(Msg::Job(job, model)).is_ok() {
            self.pending += 1;
        }
    }

    pub fn pending(&self) -> usize {
        self.pending
    }

    pub fn poll(&mut self) -> Vec<Done> {
        let mut v = Vec::new();
        while let Ok(d) = self.rx.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            v.push(d);
        }
        v
    }
}

fn worker(jobs: Receiver<Msg>, done: Sender<Done>) {
    let mut model: Option<(PathBuf, ditto_whisper::Whisper)> = None;
    let mut last_used = Instant::now();
    loop {
        match jobs.recv_timeout(Duration::from_secs(10)) {
            Ok(Msg::Job(job, path)) => {
                if model.as_ref().map(|(p, _)| p != &path).unwrap_or(true) {
                    model = None;
                    match ditto_whisper::Whisper::load(&path) {
                        Ok(w) => model = Some((path.clone(), w)),
                        Err(e) => {
                            let _ = done.send(Done { key: job.key, text: Err(e) });
                            continue;
                        }
                    }
                }
                let (_, w) = model.as_mut().unwrap();
                let pcm = audio::resample(&job.samples, job.rate, ditto_whisper::RATE);
                let text = w.transcribe(&pcm, job.prompt.as_deref());
                last_used = Instant::now();
                let _ = done.send(Done { key: job.key, text });
            }
            Err(RecvTimeoutError::Timeout) => {
                if model.is_some() && last_used.elapsed() > Duration::from_secs(90) {
                    model = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Progress of a model download.
#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub finished: bool,
    pub error: Option<String>,
}

/// Downloads a model on its own thread; progress arrives on the receiver.
pub fn download(dir: PathBuf, name: String) -> Receiver<Progress> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let r = (|| -> Result<()> {
            std::fs::create_dir_all(&dir)?;
            let url = model_url(&name);
            // Windows' own TLS (schannel), so no certificates ship with Ditto.
            let tls = native_tls::TlsConnector::new().map_err(|e| anyhow!(tr!("library.tls_setup_failed_error", error = e)))?;
            let agent = ureq::AgentBuilder::new().tls_connector(std::sync::Arc::new(tls)).build();
            let resp = agent.get(&url).call().map_err(|e| anyhow!(tr!("library.download_failed_error", error = e)))?;
            let total: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
            let part = dir.join(format!("ggml-{name}.bin.part"));
            let mut file = std::fs::File::create(&part)?;
            let mut reader = resp.into_reader();
            let mut buf = vec![0u8; 1 << 16];
            let mut done = 0u64;
            let mut last = Instant::now();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])?;
                done += n as u64;
                if last.elapsed() > Duration::from_millis(250) {
                    last = Instant::now();
                    let _ = tx.send(Progress { name: name.clone(), done, total, finished: false, error: None });
                }
            }
            file.flush()?;
            drop(file);
            if total > 0 && done != total {
                let _ = std::fs::remove_file(&part);
                return Err(anyhow!(tr!("library.download_was_cut_off_done", done = done, total = total)));
            }
            std::fs::rename(&part, model_path(&dir, &name))?;
            let _ = tx.send(Progress { name: name.clone(), done, total, finished: true, error: None });
            Ok(())
        })();
        if let Err(e) = r {
            let _ = tx.send(Progress { name, done: 0, total: 0, finished: true, error: Some(e.to_string()) });
        }
    });
    rx
}

#[cfg(test)]
mod model_tests {
    /// Needs a downloaded model: set DITTO_TEST_MODEL and DITTO_TEST_WAV.
    #[test]
    #[ignore]
    fn transcribes_real_speech() {
        let model = std::env::var("DITTO_TEST_MODEL").expect("DITTO_TEST_MODEL");
        let wav = std::env::var("DITTO_TEST_WAV").expect("DITTO_TEST_WAV");
        let (x, rate) = crate::audio::read_audio(std::path::Path::new(&wav)).unwrap();
        let x = crate::audio::resample(&x, rate, ditto_whisper::RATE);
        let mut w = ditto_whisper::Whisper::load(std::path::Path::new(&model)).unwrap();
        let t = std::time::Instant::now();
        let text = w.transcribe(&x, None).unwrap();
        println!("heard {text:?} in {:?}; title {:?}", t.elapsed(), ditto_whisper::clean_title(&text));
        assert!(text.to_lowercase().contains("nice shot"));
    }
}
