//! Device discovery and the duplex engine: one input stream runs the effect
//! chain and feeds one or more output streams through lock-free rings.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, FromSample, Host, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    SupportedBufferSize, SupportedStreamConfig,
};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::graph::{Graph, MAX_BLOCK};
use crate::resample::LinearResampler;
use crate::stats::{EngineStats, SinkStats};
use ditto_strings::tr;

/// Generous capacity; the drift logic keeps the real fill to a few blocks.
pub(crate) const RING_CAPACITY: usize = 96_000;

/// Hands state to an audio callback. The callback takes it with `try_lock`
/// on its first run, so it never blocks, and a stream that fails to build
/// leaves the state behind for the next attempt.
type Handoff<T> = Arc<Mutex<Option<T>>>;

fn take_once<T>(local: &mut Option<T>, handoff: &Handoff<T>) {
    if local.is_none() {
        if let Ok(mut g) = handoff.try_lock() {
            *local = g.take();
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: String,
}

pub fn host() -> Host {
    cpal::default_host()
}

pub fn list_devices(host: &Host, input: bool) -> Result<Vec<DeviceInfo>> {
    let default = if input { host.default_input_device() } else { host.default_output_device() }.and_then(|d| d.name().ok());
    let devices: Vec<Device> = if input { host.input_devices()?.collect() } else { host.output_devices()?.collect() };
    let mut out = Vec::new();
    for d in devices {
        let Ok(name) = d.name() else { continue };
        let cfg = if input { d.default_input_config() } else { d.default_output_config() };
        let Ok(cfg) = cfg else { continue };
        out.push(DeviceInfo {
            is_default: default.as_deref() == Some(name.as_str()),
            name,
            sample_rate: cfg.sample_rate().0,
            channels: cfg.channels(),
            format: format!("{:?}", cfg.sample_format()),
        });
    }
    Ok(out)
}

/// Finds a device whose name contains `query` (case-insensitive). An exact
/// match wins; several partial matches are an error that lists them.
pub fn find_device(host: &Host, query: &str, input: bool) -> Result<Device> {
    let q = query.to_lowercase();
    let devices: Vec<Device> = if input { host.input_devices()?.collect() } else { host.output_devices()?.collect() };
    let mut matches = Vec::new();
    for d in devices {
        let Ok(name) = d.name() else { continue };
        let lower = name.to_lowercase();
        if lower == q {
            return Ok(d);
        }
        if lower.contains(&q) {
            matches.push((name, d));
        }
    }
    let kind = if input { "input" } else { "output" };
    match matches.len() {
        0 => bail!(tr!("audio.no_kind_device_matches_query", kind = kind, query = query)),
        1 => Ok(matches.pop().unwrap().1),
        _ => {
            let names: Vec<_> = matches.iter().map(|(n, _)| n.as_str()).collect();
            bail!(tr!("audio.query_matches_several_kind_devices", query = query, kind = kind, value = names.join(" | ")))
        }
    }
}

pub fn default_device(host: &Host, input: bool) -> Result<Device> {
    let d = if input { host.default_input_device() } else { host.default_output_device() };
    d.ok_or_else(|| anyhow!(tr!("audio.no_default_value_device", value = if input { "input" } else { "output" })))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SinkRole {
    /// What others hear (the virtual cable).
    Mic,
    /// What you hear (headphones).
    Ear,
}

pub struct SinkConfig {
    pub device: Device,
    pub role: SinkRole,
}

pub struct EngineConfig {
    pub input: Device,
    pub sinks: Vec<SinkConfig>,
    /// Requested frames per callback. Falls back to the device default if refused.
    pub buffer_frames: Option<u32>,
    /// Replace the microphone with a quiet sine tone of this frequency (testing).
    pub test_tone_hz: Option<f32>,
    /// Try the low-latency WASAPI backend first (Windows), falling back to
    /// the standard one if a device refuses.
    pub low_latency: bool,
    /// With low latency: take the mic in exclusive mode for the shortest
    /// periods (no other app can use the mic meanwhile).
    pub exclusive_mic: bool,
}

/// Which backend is running, for Settings › About.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct BackendInfo {
    /// The low-latency backend is running.
    pub low_latency: bool,
    /// Its input period in ms (low-latency only).
    pub period_ms: Option<f32>,
    /// The mic is open in exclusive mode.
    pub exclusive_mic: bool,
    /// Why low latency was asked for but isn't running.
    pub fallback: Option<String>,
}

pub struct SinkHandle {
    pub role: SinkRole,
    pub device_name: String,
    pub sample_rate: u32,
    pub fixed_buffer: bool,
    pub stats: Arc<SinkStats>,
}

/// A running engine. Audio stops when it is dropped.
pub struct RunningEngine {
    _streams: Vec<Stream>,
    #[cfg(windows)]
    _wasapi: Option<crate::wasapi::Running>,
    pub backend: BackendInfo,
    pub input_name: String,
    pub sample_rate: u32,
    pub fixed_buffer: bool,
    pub stats: Arc<EngineStats>,
    pub sinks: Vec<SinkHandle>,
}

type InputState = (Graph, Vec<(SinkRole, Producer<f32>)>);

impl RunningEngine {
    /// Opens the devices and starts processing. The graph is prepared at
    /// the input device's sample rate before audio starts.
    pub fn start(cfg: EngineConfig, graph: Graph) -> Result<Self> {
        let mut backend = BackendInfo::default();
        #[allow(unused_mut)]
        let mut graph = graph;
        if cfg.low_latency && cfg.test_tone_hz.is_none() {
            #[cfg(windows)]
            match Self::start_low_latency(&cfg, graph) {
                Ok(eng) => return Ok(eng),
                Err((e, g)) => {
                    eprintln!("[audio] low latency unavailable, using standard: {e:#}");
                    backend.fallback = Some(format!("{e:#}"));
                    graph = g;
                }
            }
            #[cfg(not(windows))]
            {
                backend.fallback = Some("only on Windows".into());
            }
        }
        let mut eng = Self::start_standard(cfg, graph)?;
        eng.backend = backend;
        Ok(eng)
    }

    #[cfg(windows)]
    fn start_low_latency(cfg: &EngineConfig, graph: Graph) -> std::result::Result<Self, (anyhow::Error, Graph)> {
        let input_name = cfg.input.name().unwrap_or_else(|_| "?".into());
        let sinks: Vec<(SinkRole, String)> = cfg.sinks.iter().map(|s| (s.role, s.device.name().unwrap_or_default())).collect();
        let stats = Arc::new(EngineStats::default());
        let started = crate::wasapi::start(&input_name, &sinks, graph, stats.clone(), cfg.exclusive_mic)?;
        let rate = started.input.sample_rate;
        Ok(Self {
            _streams: Vec::new(),
            _wasapi: Some(started.running),
            backend: BackendInfo {
                low_latency: true,
                period_ms: Some(started.input.period_frames as f32 * 1000.0 / rate as f32),
                exclusive_mic: started.input.exclusive,
                fallback: None,
            },
            input_name,
            sample_rate: rate,
            fixed_buffer: true,
            stats,
            sinks: started
                .sinks
                .into_iter()
                .map(|(role, o, stats)| SinkHandle { role, device_name: o.name, sample_rate: o.sample_rate, fixed_buffer: true, stats })
                .collect(),
        })
    }

    fn start_standard(cfg: EngineConfig, mut graph: Graph) -> Result<Self> {
        let input_name = cfg.input.name().unwrap_or_else(|_| "?".into());
        let in_supported = cfg.input.default_input_config().context("reading input device format")?;
        let rate = in_supported.sample_rate().0;
        graph.prepare(rate as f32);

        let stats = Arc::new(EngineStats::default());
        stats.sample_rate.store(rate, Ordering::Relaxed);
        stats.chain_latency.store(graph.latency_samples() as u32, Ordering::Relaxed);
        let mut producers = Vec::new();
        let mut streams = Vec::new();
        let mut sinks = Vec::new();

        // Outputs first, so they are already pulling when input starts pushing.
        for sink in cfg.sinks {
            let device_name = sink.device.name().unwrap_or_else(|_| "?".into());
            let supported = pick_output_config(&sink.device, rate)?;
            let (prod, cons) = RingBuffer::<f32>::new(RING_CAPACITY);
            producers.push((sink.role, prod));
            let handoff: Handoff<Consumer<f32>> = Arc::new(Mutex::new(Some(cons)));
            let sink_stats = Arc::new(SinkStats::default());
            let (stream, fixed) = with_buffer_fallback(&supported, cfg.buffer_frames, |config| {
                build_output_any(&sink.device, supported.sample_format(), config, handoff.clone(), rate, sink_stats.clone(), stats.clone())
            })
            .with_context(|| format!("opening output \"{device_name}\""))?;
            stream.play()?;
            streams.push(stream);
            sinks.push(SinkHandle {
                role: sink.role,
                device_name,
                sample_rate: supported.sample_rate().0,
                fixed_buffer: fixed,
                stats: sink_stats,
            });
        }

        let handoff: Handoff<InputState> = Arc::new(Mutex::new(Some((graph, producers))));
        let (in_stream, fixed) = with_buffer_fallback(&in_supported, cfg.buffer_frames, |config| {
            build_input_any(&cfg.input, in_supported.sample_format(), config, handoff.clone(), stats.clone(), cfg.test_tone_hz)
        })
        .with_context(|| format!("opening input \"{input_name}\""))?;
        in_stream.play()?;
        streams.push(in_stream);

        Ok(Self {
            _streams: streams,
            #[cfg(windows)]
            _wasapi: None,
            backend: BackendInfo::default(),
            input_name,
            sample_rate: rate,
            fixed_buffer: fixed,
            stats,
            sinks,
        })
    }

    /// Rough end-to-end latency for one sink, in milliseconds.
    pub fn latency_ms(&self, sink: &SinkHandle) -> f32 {
        let rate = self.sample_rate as f32;
        let in_block = self.stats.in_block.load(Ordering::Relaxed) as f32;
        let out_block = sink.stats.out_block.load(Ordering::Relaxed) as f32 * rate / sink.sample_rate as f32;
        let buffered = sink.stats.buffered.load(Ordering::Relaxed) as f32;
        let fx = self.stats.chain_latency.load(Ordering::Relaxed) as f32;
        (in_block + out_block + buffered + fx) / rate * 1000.0
    }
}

fn with_buffer_fallback<F>(supported: &SupportedStreamConfig, frames: Option<u32>, mut build: F) -> Result<(Stream, bool)>
where
    F: FnMut(&StreamConfig) -> Result<Stream>,
{
    let mut config: StreamConfig = supported.config();
    if let Some(n) = frames {
        let allowed = match supported.buffer_size() {
            SupportedBufferSize::Range { min, max } => (*min..=*max).contains(&n),
            SupportedBufferSize::Unknown => true,
        };
        if allowed {
            config.buffer_size = BufferSize::Fixed(n);
            if let Ok(s) = build(&config) {
                return Ok((s, true));
            }
        }
        config.buffer_size = BufferSize::Default;
    }
    Ok((build(&config)?, false))
}

/// Prefer an output format at the engine's rate so no resampling is needed.
fn pick_output_config(device: &Device, rate: u32) -> Result<SupportedStreamConfig> {
    let default = device.default_output_config()?;
    if default.sample_rate().0 == rate {
        return Ok(default);
    }
    if let Ok(configs) = device.supported_output_configs() {
        for c in configs {
            if c.min_sample_rate().0 <= rate && rate <= c.max_sample_rate().0 && c.sample_format() == default.sample_format() {
                return Ok(c.with_sample_rate(cpal::SampleRate(rate)));
            }
        }
    }
    Ok(default)
}

fn err_fn(label: &'static str) -> impl FnMut(cpal::StreamError) + Send + 'static {
    move |e| eprintln!("[{label}] stream error: {e}")
}

#[inline]
fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

// ---------- input: capture, run the chain, fan out ----------

fn build_input_any(
    device: &Device,
    format: SampleFormat,
    config: &StreamConfig,
    handoff: Handoff<InputState>,
    stats: Arc<EngineStats>,
    tone: Option<f32>,
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => build_input::<f32>(device, config, handoff, stats, tone),
        SampleFormat::I16 => build_input::<i16>(device, config, handoff, stats, tone),
        SampleFormat::I32 => build_input::<i32>(device, config, handoff, stats, tone),
        SampleFormat::U16 => build_input::<u16>(device, config, handoff, stats, tone),
        other => Err(anyhow!(tr!("audio.unsupported_input_sample_format_other", other = format!("{:?}", other)))),
    }
}

/// The input side shared by both backends: takes a block of mic audio,
/// runs the graph and pushes MIC/EAR to the output rings.
pub(crate) struct InputProcessor {
    graph: Graph,
    producers: Vec<(SinkRole, Producer<f32>)>,
    stats: Arc<EngineStats>,
    mono: Vec<f32>,
    mic: Vec<f32>,
    ear: Vec<f32>,
}

impl InputProcessor {
    pub(crate) fn new(graph: Graph, producers: Vec<(SinkRole, Producer<f32>)>, stats: Arc<EngineStats>) -> Self {
        Self { graph, producers, stats, mono: vec![0.0; MAX_BLOCK], mic: vec![0.0; MAX_BLOCK], ear: vec![0.0; MAX_BLOCK] }
    }

    /// Processes `frames` samples (at most [`MAX_BLOCK`]) that `fill` writes
    /// into the mono input buffer.
    #[inline]
    pub(crate) fn process(&mut self, frames: usize, fill: impl FnOnce(&mut [f32])) {
        let frames = frames.min(MAX_BLOCK);
        let buf = &mut self.mono[..frames];
        fill(buf);
        let stats = &self.stats;
        stats.in_block.store(frames as u32, Ordering::Relaxed);
        stats.in_peak.store(peak(buf).to_bits(), Ordering::Relaxed);

        let (m, e) = (&mut self.mic[..frames], &mut self.ear[..frames]);
        self.graph.process(buf, m, e);

        stats.out_peak.store(peak(m).to_bits(), Ordering::Relaxed);
        stats.ear_peak.store(peak(e).to_bits(), Ordering::Relaxed);
        for (role, p) in self.producers.iter_mut() {
            let src: &[f32] = if *role == SinkRole::Mic { m } else { e };
            if p.slots() < src.len() {
                stats.overruns.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let Ok(mut chunk) = p.write_chunk_uninit(src.len()) {
                let (a, b) = chunk.as_mut_slices();
                for (dst, s) in a.iter_mut().chain(b.iter_mut()).zip(src.iter()) {
                    dst.write(*s);
                }
                // SAFETY: the loop above wrote all `src.len()` slots of the chunk.
                unsafe { chunk.commit_all() };
            }
        }
    }
}

fn build_input<T>(
    device: &Device,
    config: &StreamConfig,
    handoff: Handoff<InputState>,
    stats: Arc<EngineStats>,
    tone: Option<f32>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let tone_inc = tone.map(|hz| hz / config.sample_rate.0 as f32).unwrap_or(0.0);
    let mut tone_phase = 0.0f32;
    let mut state: Option<InputState> = None;
    let mut proc: Option<InputProcessor> = None;

    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if proc.is_none() {
                take_once(&mut state, &handoff);
                if let Some((graph, producers)) = state.take() {
                    proc = Some(InputProcessor::new(graph, producers, stats.clone()));
                }
            }
            let Some(p) = proc.as_mut() else { return };
            let frames = data.len() / channels;
            p.process(frames, |buf| {
                if tone.is_some() {
                    for s in buf.iter_mut() {
                        *s = 0.1 * (std::f32::consts::TAU * tone_phase).sin();
                        tone_phase = (tone_phase + tone_inc).fract();
                    }
                } else {
                    // Channel 0 only: many USB mics are stereo with one live channel.
                    for (s, frame) in buf.iter_mut().zip(data.chunks_exact(channels)) {
                        *s = f32::from_sample(frame[0]);
                    }
                }
            });
        },
        err_fn("input"),
        None,
    )?;
    Ok(stream)
}

// ---------- output: drain a ring, resample, keep latency bounded ----------

fn build_output_any(
    device: &Device,
    format: SampleFormat,
    config: &StreamConfig,
    handoff: Handoff<Consumer<f32>>,
    engine_rate: u32,
    sink: Arc<SinkStats>,
    engine: Arc<EngineStats>,
) -> Result<Stream> {
    match format {
        SampleFormat::F32 => build_output::<f32>(device, config, handoff, engine_rate, sink, engine),
        SampleFormat::I16 => build_output::<i16>(device, config, handoff, engine_rate, sink, engine),
        SampleFormat::I32 => build_output::<i32>(device, config, handoff, engine_rate, sink, engine),
        SampleFormat::U16 => build_output::<u16>(device, config, handoff, engine_rate, sink, engine),
        other => Err(anyhow!(tr!("audio.unsupported_output_sample_format_other", other = format!("{:?}", other)))),
    }
}

/// The output side shared by both backends: drains a ring, resamples to
/// the device rate and keeps latency bounded when clocks drift.
pub(crate) struct OutputFeeder {
    cons: Consumer<f32>,
    rs: LinearResampler,
    /// Not primed: output silence until enough audio is buffered. Re-entered
    /// after an underrun, so a slow input clock costs one short gap instead
    /// of constant crackle.
    primed: bool,
    sink: Arc<SinkStats>,
    engine: Arc<EngineStats>,
}

impl OutputFeeder {
    pub(crate) fn new(cons: Consumer<f32>, engine_rate: u32, device_rate: u32, sink: Arc<SinkStats>, engine: Arc<EngineStats>) -> Self {
        Self { cons, rs: LinearResampler::new(engine_rate, device_rate), primed: false, sink, engine }
    }

    /// Produces `frames` samples, handing each to `put(frame, value)`.
    #[inline]
    pub(crate) fn fill(&mut self, frames: usize, mut put: impl FnMut(usize, f32)) {
        let (cons, sink) = (&mut self.cons, &self.sink);
        sink.out_block.store(frames as u32, Ordering::Relaxed);

        // Everything in engine-rate samples.
        let need = (frames as f64 * self.rs.step()).ceil() as usize + 2;
        let in_block = self.engine.in_block.load(Ordering::Relaxed).max(1) as usize;
        let target = need + in_block / 2;
        let ceiling = target + in_block + need;

        let fill = cons.slots();
        if fill > ceiling {
            // A faster input clock: drop the excess so latency can't creep.
            let excess = fill - target;
            if let Ok(chunk) = cons.read_chunk(excess) {
                chunk.commit_all();
            }
            sink.dropped.fetch_add(excess as u64, Ordering::Relaxed);
        }
        if !self.primed && cons.slots() >= target {
            self.primed = true;
        }

        let mut starved = false;
        for f in 0..frames {
            let v = if self.primed {
                let (s, dry) = self.rs.next_sample(|| cons.pop().ok());
                starved |= dry;
                s
            } else {
                0.0
            };
            put(f, v.clamp(-1.0, 1.0));
        }
        if starved {
            self.primed = false;
            sink.underruns.fetch_add(1, Ordering::Relaxed);
        }
        sink.buffered.store(cons.slots() as u32, Ordering::Relaxed);
    }
}

fn build_output<T>(
    device: &Device,
    config: &StreamConfig,
    handoff: Handoff<Consumer<f32>>,
    engine_rate: u32,
    sink: Arc<SinkStats>,
    engine: Arc<EngineStats>,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let device_rate = config.sample_rate.0;
    let mut cons: Option<Consumer<f32>> = None;
    let mut feeder: Option<OutputFeeder> = None;

    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if feeder.is_none() {
                take_once(&mut cons, &handoff);
                if let Some(c) = cons.take() {
                    feeder = Some(OutputFeeder::new(c, engine_rate, device_rate, sink.clone(), engine.clone()));
                }
            }
            let Some(feeder) = feeder.as_mut() else {
                data.iter_mut().for_each(|x| *x = T::from_sample(0.0f32));
                return;
            };
            let frames = data.len() / channels;
            feeder.fill(frames, |f, v| {
                let v = T::from_sample(v);
                data[f * channels..(f + 1) * channels].iter_mut().for_each(|x| *x = v);
            });
        },
        err_fn("output"),
        None,
    )?;
    Ok(stream)
}
