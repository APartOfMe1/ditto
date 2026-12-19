//! Plays a downloaded audio file into a ring buffer, with seek and pause.
//!
//! A decoder thread keeps the ring a little ahead of the audio thread; the
//! bus ([`StreamReader`]) takes exactly what it plays, so the ring's fill
//! tells the decoder how far ahead it is and where playback really is.

use std::collections::VecDeque;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, Result};
use ditto_engine::resample::LinearResampler;
use rtrb::{Consumer, Producer};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymErr;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Audio the decoder keeps queued ahead of playback, in seconds.
const AHEAD: f64 = 0.12;
/// Samples the reader waits for before (re)starting, so it doesn't stutter.
const PRIME: usize = 1024;

/// Reads the ring on the audio thread: exactly what it plays, nothing more.
pub struct StreamReader {
    rx: Consumer<f32>,
    priming: bool,
}

impl StreamReader {
    pub fn new(rx: Consumer<f32>) -> Self {
        Self { rx, priming: true }
    }

    pub fn flush(&mut self) {
        let n = self.rx.slots();
        if let Ok(c) = self.rx.read_chunk(n) {
            c.commit_all();
        }
        self.priming = true;
    }

    /// Adds the next block into `out`; false if it played nothing.
    pub fn render(&mut self, out: &mut [f32]) -> bool {
        let have = self.rx.slots();
        if self.priming {
            if have < PRIME.max(out.len()) {
                return false;
            }
            self.priming = false;
        }
        let n = have.min(out.len());
        if n == 0 {
            self.priming = true;
            return false;
        }
        if let Ok(chunk) = self.rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            for (o, s) in out.iter_mut().zip(a.iter().chain(b.iter())) {
                *o += *s;
            }
            chunk.commit_all();
        }
        if n < out.len() {
            self.priming = true; // ran dry: build up again before resuming
        }
        true
    }
}

/// What the module reads about a playing file.
#[derive(Default)]
pub struct Status {
    /// Playback position in output samples.
    pub pos: AtomicU64,
    /// Length in seconds (f64 bits); 0 if unknown.
    dur: AtomicU64,
    pub ended: AtomicBool,
    pub error: Mutex<Option<String>>,
}

impl Status {
    pub fn duration(&self) -> Option<f64> {
        let d = f64::from_bits(self.dur.load(Ordering::Relaxed));
        (d > 0.0).then_some(d)
    }
}

/// A stretch of the file to stop at or loop (a cue point with an end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub start: f64,
    pub end: f64,
    pub looped: bool,
}

enum Cmd {
    Seek(f64),
    Pause(bool),
    Region(Option<Region>),
}

pub struct Player {
    pub status: Arc<Status>,
    rate: u32,
    tx: Sender<Cmd>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Producer<f32>>>,
}

impl Player {
    /// Starts playing `path` from `start` seconds. `flush` is raised whenever
    /// the reader must drop what it has buffered (seek, pause).
    pub fn start(path: PathBuf, rate: u32, start: f64, paused: bool, dur_hint: Option<f64>, tx: Producer<f32>, flush: Arc<AtomicBool>) -> Self {
        let status = Arc::new(Status::default());
        status.dur.store(dur_hint.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
        status.pos.store((start * rate as f64) as u64, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let (ctx, crx) = channel();
        let (st, sp) = (status.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("media-player".into())
            .spawn(move || {
                let mut w = Worker { tx, flush, status: st.clone(), stop: sp, cmds: crx, rate, written: 0, paused, pause_at: start, region: None };
                if let Err(e) = w.run(&path, start) {
                    *st.error.lock().unwrap() = Some(format!("{e:#}"));
                    st.ended.store(true, Ordering::Relaxed);
                }
                w.tx
            })
            .expect("spawn player");
        Self { status, rate, tx: ctx, stop, thread: Some(thread) }
    }

    pub fn position(&self) -> f64 {
        self.status.pos.load(Ordering::Relaxed) as f64 / self.rate as f64
    }

    pub fn ended(&self) -> bool {
        self.status.ended.load(Ordering::Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.status.error.lock().unwrap().clone()
    }

    pub fn seek(&mut self, secs: f64) {
        let secs = match self.status.duration() {
            Some(d) => secs.clamp(0.0, (d - 0.05).max(0.0)),
            None => secs.max(0.0),
        };
        self.status.pos.store((secs * self.rate as f64) as u64, Ordering::Relaxed);
        self.status.ended.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Seek(secs));
    }

    /// Stops (or loops) at `region.end`. None plays to the end of the file.
    pub fn set_region(&mut self, region: Option<Region>) {
        let _ = self.tx.send(Cmd::Region(region));
    }

    pub fn set_paused(&mut self, p: bool) {
        let _ = self.tx.send(Cmd::Pause(p));
    }

    /// Stops the thread and hands back the ring's writer.
    pub fn stop(mut self) -> Option<Producer<f32>> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().and_then(|t| t.join().ok())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    rate: u32,
    buf: Option<SampleBuffer<f32>>,
}

impl Source {
    fn open(path: &PathBuf) -> Result<Self> {
        let file = File::open(path)?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())?;
        let format = probed.format;
        let track = format.default_track().ok_or_else(|| anyhow!("no audio track"))?;
        let id = track.id;
        let rate = track.codec_params.sample_rate.ok_or_else(|| anyhow!("unknown sample rate"))?;
        let decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
        Ok(Self { format, decoder, track: id, rate, buf: None })
    }

    fn duration(&self) -> Option<f64> {
        let t = self.format.tracks().iter().find(|t| t.id == self.track)?;
        let n = t.codec_params.n_frames?;
        Some(n as f64 / self.rate as f64)
    }

    fn seek(&mut self, secs: f64) -> Result<()> {
        self.format.seek(SeekMode::Accurate, SeekTo::Time { time: Time::from(secs), track_id: Some(self.track) })?;
        self.decoder.reset();
        Ok(())
    }

    /// Decodes the next packet, downmixed to mono, into `out`. False at the end.
    fn next(&mut self, out: &mut VecDeque<f32>) -> Result<bool> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymErr::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(SymErr::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymErr::DecodeError(_)) => continue, // one bad packet: skip it
                Err(e) => return Err(e.into()),
            };
            let spec = *decoded.spec();
            let chans = spec.channels.count().max(1);
            let need = decoded.capacity() as u64;
            if self.buf.as_ref().is_none_or(|b| b.capacity() < decoded.capacity() * chans) {
                self.buf = Some(SampleBuffer::new(need, spec));
            }
            let b = self.buf.as_mut().unwrap();
            b.copy_interleaved_ref(decoded);
            for frame in b.samples().chunks(chans) {
                out.push_back(frame.iter().sum::<f32>() / chans as f32);
            }
            return Ok(true);
        }
    }
}

struct Worker {
    tx: Producer<f32>,
    flush: Arc<AtomicBool>,
    status: Arc<Status>,
    stop: Arc<AtomicBool>,
    cmds: Receiver<Cmd>,
    rate: u32,
    /// Output samples written since the last seek, counted from time 0.
    written: u64,
    paused: bool,
    pause_at: f64,
    region: Option<Region>,
}

impl Worker {
    fn heard(&self) -> u64 {
        let fill = (self.tx.buffer().capacity() - self.tx.slots()) as u64;
        self.written.saturating_sub(fill)
    }

    fn run(&mut self, path: &PathBuf, start: f64) -> Result<()> {
        let mut src = Source::open(path)?;
        if let Some(d) = src.duration() {
            self.status.dur.store(d.to_bits(), Ordering::Relaxed);
        }
        let mut rs = LinearResampler::new(src.rate, self.rate);
        let mut input: VecDeque<f32> = VecDeque::with_capacity(8192);
        let mut eof = false;
        let ahead = (AHEAD * self.rate as f64) as usize;
        let mut seek_to = (start > 0.0).then_some(start);
        self.written = (start * self.rate as f64) as u64;

        while !self.stop.load(Ordering::Relaxed) {
            while let Ok(c) = self.cmds.try_recv() {
                match c {
                    Cmd::Seek(t) => {
                        if self.paused {
                            self.pause_at = t;
                        } else {
                            seek_to = Some(t);
                        }
                    }
                    Cmd::Pause(true) if !self.paused => {
                        self.pause_at = self.heard() as f64 / self.rate as f64;
                        self.paused = true;
                        self.flush.store(true, Ordering::Relaxed);
                    }
                    Cmd::Pause(false) if self.paused => {
                        self.paused = false;
                        seek_to = Some(self.pause_at);
                    }
                    Cmd::Pause(_) => {}
                    Cmd::Region(r) => self.region = r,
                }
            }
            if let Some(t) = seek_to.take() {
                // A failed seek (past the end) just ends playback.
                eof = src.seek(t).is_err();
                input.clear();
                rs = LinearResampler::new(src.rate, self.rate);
                self.written = (t * self.rate as f64) as u64;
                self.flush.store(true, Ordering::Relaxed);
                self.status.ended.store(false, Ordering::Relaxed);
                // Let the reader drop the old audio before new audio arrives.
                std::thread::sleep(Duration::from_millis(15));
            }
            if self.paused {
                self.status.pos.store((self.pause_at * self.rate as f64) as u64, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let fill = self.tx.buffer().capacity() - self.tx.slots();
            self.status.pos.store(self.heard(), Ordering::Relaxed);
            if eof && input.len() < 2 {
                if fill == 0 {
                    self.status.ended.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            if fill >= ahead {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            let end = self.region.map(|r| (r.end * self.rate as f64) as u64);
            if let (Some(r), Some(e)) = (self.region, end) {
                if self.written >= e {
                    if r.looped && r.end > r.start + 0.05 {
                        // Back to the start without a flush: the loop joins up seamlessly.
                        eof = src.seek(r.start).is_err();
                        input.clear();
                        rs = LinearResampler::new(src.rate, self.rate);
                        self.written = (r.start * self.rate as f64) as u64;
                    } else {
                        eof = true;
                        input.clear();
                    }
                    continue;
                }
            }
            let room = match end {
                Some(e) => (ahead - fill).min(e.saturating_sub(self.written) as usize),
                None => ahead - fill,
            };
            for _ in 0..room {
                while input.len() < 4 && !eof {
                    eof = !src.next(&mut input)?;
                }
                if input.len() < 2 && eof {
                    break;
                }
                let (s, _) = rs.next_sample(|| input.pop_front());
                if self.tx.push(s).is_err() {
                    break;
                }
                self.written += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn reader_takes_only_what_it_plays() {
        let (mut tx, rx) = RingBuffer::new(8192);
        let mut r = StreamReader::new(rx);
        for i in 0..2000 {
            tx.push(i as f32).unwrap();
        }
        let mut out = vec![0.0; 256];
        assert!(r.render(&mut out));
        assert_eq!(out[0], 0.0);
        assert_eq!(out[255], 255.0);
        assert_eq!(tx.slots(), 8192 - (2000 - 256));
    }

    #[test]
    fn reader_waits_to_prime() {
        let (mut tx, rx) = RingBuffer::new(8192);
        let mut r = StreamReader::new(rx);
        for _ in 0..100 {
            tx.push(1.0).unwrap();
        }
        let mut out = vec![0.0; 64];
        assert!(!r.render(&mut out));
        assert_eq!(out[0], 0.0);
    }

    fn test_wav(dir: &std::path::Path) -> PathBuf {
        let path = dir.join("t.wav");
        let rate = 16_000u32;
        let x: Vec<f32> = (0..rate * 2).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        crate::audio::write_wav(&path, &x, rate).unwrap();
        path
    }

    /// Runs a fake audio thread until `done` or `limit` blocks; returns seconds played.
    fn drive(p: &Player, reader: &mut StreamReader, flush: &AtomicBool, limit: usize, done: impl Fn(&Player) -> bool) -> f64 {
        let mut out = vec![0.0f32; 480];
        let mut played = 0usize;
        for _ in 0..limit {
            if flush.swap(false, Ordering::Relaxed) {
                reader.flush();
            }
            out.iter_mut().for_each(|o| *o = 0.0);
            if reader.render(&mut out) {
                played += out.len();
            }
            std::thread::sleep(Duration::from_millis(2));
            if done(p) {
                break;
            }
        }
        played as f64 / 48_000.0
    }

    #[test]
    fn play_once_region_stops_at_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = RingBuffer::new(48_000);
        let flush = Arc::new(AtomicBool::new(false));
        let mut p = Player::start(test_wav(dir.path()), 48_000, 0.5, false, None, tx, flush.clone());
        p.set_region(Some(Region { start: 0.5, end: 1.0, looped: false }));
        let mut reader = StreamReader::new(rx);
        let secs = drive(&p, &mut reader, &flush, 2000, Player::ended);
        assert!(p.ended());
        assert!((0.4..0.65).contains(&secs), "played {secs} s");
    }

    #[test]
    fn loop_region_goes_round() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = RingBuffer::new(48_000);
        let flush = Arc::new(AtomicBool::new(false));
        let mut p = Player::start(test_wav(dir.path()), 48_000, 0.2, false, None, tx, flush.clone());
        p.set_region(Some(Region { start: 0.2, end: 0.4, looped: true }));
        let mut reader = StreamReader::new(rx);
        // Go until 2.5 s have played: a busy machine feeds the ring slower,
        // so a fixed number of steps isn't enough there.
        let mut secs = 0.0;
        for _ in 0..50 {
            secs += drive(&p, &mut reader, &flush, 100, |_| false);
            if secs > 2.5 {
                break;
            }
        }
        assert!(!p.ended());
        assert!(secs > 2.5, "played only {secs} s");
        let pos = p.position();
        assert!((0.1..0.45).contains(&pos), "position {pos} outside the loop");
    }

    /// Writes a short WAV and plays it through the player, checking the
    /// position, a seek and the end.
    #[test]
    fn plays_seeks_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.wav");
        let rate = 16_000u32;
        let x: Vec<f32> = (0..rate * 2).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        crate::audio::write_wav(&path, &x, rate).unwrap();

        let (tx, rx) = RingBuffer::new(48_000);
        let flush = Arc::new(AtomicBool::new(false));
        let mut p = Player::start(path, 48_000, 0.0, false, None, tx, flush.clone());
        let mut reader = StreamReader::new(rx);
        let mut out = vec![0.0f32; 480];
        let mut played = 0usize;
        // Run the "audio thread" in fake real time until the player ends.
        let mut seeked = false;
        for _ in 0..2000 {
            if flush.swap(false, Ordering::Relaxed) {
                reader.flush();
            }
            out.iter_mut().for_each(|o| *o = 0.0);
            if reader.render(&mut out) {
                played += out.len();
            }
            std::thread::sleep(Duration::from_millis(2));
            if !seeked && p.position() > 0.3 {
                p.seek(1.5);
                seeked = true;
            }
            if p.ended() {
                break;
            }
        }
        assert!(p.error().is_none(), "{:?}", p.error());
        assert_eq!(p.status.duration().map(|d| (d * 10.0).round()), Some(20.0));
        assert!(p.ended(), "never ended; at {}", p.position());
        // About 0.3 s before the seek plus 0.5 s after it.
        let secs = played as f64 / 48_000.0;
        assert!((0.6..1.2).contains(&secs), "played {secs} s");
        assert!(p.stop().is_some());
    }
}
