//! Low-latency Windows backend: WASAPI shared mode through `IAudioClient3`,
//! asking each device for the shortest period its driver allows (often
//! 128–144 frames, about 3 ms, instead of the usual 10 ms). Event-driven:
//! one thread per device, at "Pro Audio" priority.
//!
//! Every device is opened and checked before any audio runs, so if one
//! refuses, the caller gets its graph back and falls back to the standard
//! backend.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, bail, Context, Result};
use rtrb::RingBuffer;
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eRender, IAudioCaptureClient, IAudioClient3, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};

use crate::graph::{Graph, MAX_BLOCK};
use crate::io::{InputProcessor, OutputFeeder, SinkRole, RING_CAPACITY};
use crate::stats::{EngineStats, SinkStats};

/// Running low-latency streams; stops and joins its threads when dropped.
pub struct Running {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// What one opened device reported.
#[derive(Clone, Debug)]
pub struct Opened {
    pub name: String,
    pub sample_rate: u32,
    /// Frames per period the device runs at.
    pub period_frames: u32,
    /// Opened in exclusive mode (mic only, when asked for).
    pub exclusive: bool,
}

pub struct Started {
    pub running: Running,
    pub input: Opened,
    pub sinks: Vec<(SinkRole, Opened, Arc<SinkStats>)>,
}

/// Opens `input` and each sink by device name, then starts audio with
/// `graph`. On failure nothing is left running and the graph comes back.
/// `exclusive_mic` asks for the mic in exclusive mode (shortest periods,
/// but no other app can use that mic meanwhile); shared mode is the fallback.
pub fn start(input: &str, sinks: &[(SinkRole, String)], mut graph: Graph, stats: Arc<EngineStats>, exclusive_mic: bool) -> std::result::Result<Started, (anyhow::Error, Graph)> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    let abort = |threads: Vec<JoinHandle<()>>, stop: &AtomicBool| {
        stop.store(true, Ordering::Relaxed);
        for t in threads {
            let _ = t.join();
        }
    };

    // Capture first: its rate is the engine's rate.
    let (go_in_tx, go_in_rx) = channel::<Option<InputProcessor>>();
    let (ready_tx, ready_rx) = channel::<Result<Opened>>();
    threads.push(spawn_capture(input.to_string(), exclusive_mic, stop.clone(), ready_tx, go_in_rx));
    let opened_in = match ready_rx.recv().unwrap_or_else(|_| Err(anyhow!("capture thread ended"))) {
        Ok(o) => o,
        Err(e) => {
            abort(threads, &stop);
            return Err((e, graph));
        }
    };
    let rate = opened_in.sample_rate;

    let mut go_out = Vec::new();
    let mut opened_sinks = Vec::new();
    for (role, name) in sinks {
        let (go_tx, go_rx) = channel::<Option<OutputFeeder>>();
        let (ready_tx, ready_rx) = channel::<Result<Opened>>();
        threads.push(spawn_render(name.clone(), stop.clone(), ready_tx, go_rx));
        match ready_rx.recv().unwrap_or_else(|_| Err(anyhow!("render thread ended"))) {
            Ok(o) => {
                go_out.push(go_tx);
                opened_sinks.push((*role, o, Arc::new(SinkStats::default())));
            }
            Err(e) => {
                // Unblock the threads already waiting, then stop them.
                let _ = go_in_tx.send(None);
                for g in go_out {
                    let _ = g.send(None);
                }
                abort(threads, &stop);
                return Err((e.context(format!("opening output \"{name}\"")), graph));
            }
        }
    }

    // Everything opened: wire the rings and start.
    graph.prepare(rate as f32);
    stats.sample_rate.store(rate, Ordering::Relaxed);
    stats.chain_latency.store(graph.latency_samples() as u32, Ordering::Relaxed);
    let mut producers = Vec::new();
    for ((role, o, sink_stats), go) in opened_sinks.iter().zip(&go_out) {
        let (prod, cons) = RingBuffer::<f32>::new(RING_CAPACITY);
        producers.push((*role, prod));
        let _ = go.send(Some(OutputFeeder::new(cons, rate, o.sample_rate, sink_stats.clone(), stats.clone())));
    }
    let _ = go_in_tx.send(Some(InputProcessor::new(graph, producers, stats)));
    Ok(Started { running: Running { stop, threads }, input: opened_in, sinks: opened_sinks })
}

// ---------------------------------------------------------------- threads

fn spawn_capture(name: String, exclusive: bool, stop: Arc<AtomicBool>, ready: Sender<Result<Opened>>, go: Receiver<Option<InputProcessor>>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("ditto-wasapi-in".into())
        .spawn(move || {
            let _com = Com::init();
            let opened = if exclusive {
                Stream::open_exclusive(&name).or_else(|e| {
                    eprintln!("[wasapi input] exclusive mode refused, using shared: {e:#}");
                    Stream::open(&name, true)
                })
            } else {
                Stream::open(&name, true)
            };
            let dev = match opened {
                Ok(d) => d,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let _ = ready.send(Ok(dev.opened.clone()));
            let Ok(Some(mut proc)) = go.recv() else { return };
            let _mmcss = Mmcss::enter();
            if let Err(e) = dev.run_capture(&stop, &mut proc) {
                eprintln!("[wasapi input] {e:#}");
            }
        })
        .expect("spawn capture thread")
}

fn spawn_render(name: String, stop: Arc<AtomicBool>, ready: Sender<Result<Opened>>, go: Receiver<Option<OutputFeeder>>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("ditto-wasapi-out".into())
        .spawn(move || {
            let _com = Com::init();
            let dev = match Stream::open(&name, false) {
                Ok(d) => d,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let _ = ready.send(Ok(dev.opened.clone()));
            let Ok(Some(mut feeder)) = go.recv() else { return };
            let _mmcss = Mmcss::enter();
            if let Err(e) = dev.run_render(&stop, &mut feeder) {
                eprintln!("[wasapi output] {e:#}");
            }
        })
        .expect("spawn render thread")
}

// ---------------------------------------------------------------- one stream

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    F32,
    I16,
    I32,
}

/// An initialized (not yet started) shared-mode stream on one device.
struct Stream {
    client: IAudioClient3,
    event: Event,
    format: Format,
    channels: usize,
    opened: Opened,
}

impl Stream {
    fn open(name: &str, capture: bool) -> Result<Self> {
        // SAFETY: plain COM calls on interfaces this thread created; the mix
        // format pointer is read while valid and freed with CoTaskMemFree.
        unsafe {
            let device = find_device(name, capture)?;
            let client: IAudioClient3 = device.Activate(CLSCTX_ALL, None).context("this device has no low-latency audio client")?;
            let fmt_ptr = client.GetMixFormat()?;
            let parsed = parse_format(&*fmt_ptr);
            let rate = (*fmt_ptr).nSamplesPerSec;
            let channels = (*fmt_ptr).nChannels as usize;
            let result = (|| -> Result<(Format, u32)> {
                let format = parsed?;
                let (mut default, mut fundamental, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
                client.GetSharedModeEnginePeriod(fmt_ptr, &mut default, &mut fundamental, &mut min, &mut max)?;
                if std::env::var_os("DITTO_DEBUG_AUDIO").is_some() {
                    eprintln!("[wasapi] {name}: {rate} Hz, {channels} ch, periods default {default} / min {min} / max {max} / step {fundamental} frames");
                }
                let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
                // The shortest period; if another app has fixed the device's
                // period, use that one instead.
                let period = match client.InitializeSharedAudioStream(flags, min, fmt_ptr, None) {
                    Ok(()) => min,
                    Err(_) => {
                        let mut cur_fmt: *mut WAVEFORMATEX = std::ptr::null_mut();
                        let mut cur = 0u32;
                        client.GetCurrentSharedModeEnginePeriod(&mut cur_fmt, &mut cur)?;
                        if !cur_fmt.is_null() {
                            CoTaskMemFree(Some(cur_fmt as *const _));
                        }
                        client.InitializeSharedAudioStream(flags, cur.max(min), fmt_ptr, None).context("starting a low-latency stream")?;
                        cur.max(min)
                    }
                };
                Ok((format, period))
            })();
            CoTaskMemFree(Some(fmt_ptr as *const _));
            let (format, period) = result.with_context(|| format!("\"{name}\""))?;
            let event = Event::new()?;
            client.SetEventHandle(event.0)?;
            Ok(Self { client, event, format, channels: channels.max(1), opened: Opened { name: name.to_string(), sample_rate: rate, period_frames: period, exclusive: false } })
        }
    }

    /// A capture stream in exclusive mode at the device's minimum period
    /// (typically 3 ms for USB mics, against 10 ms shared).
    fn open_exclusive(name: &str) -> Result<Self> {
        // SAFETY: plain COM calls on interfaces this thread created; the
        // formats passed are valid WAVEFORMATEXTENSIBLE values on the stack.
        unsafe {
            let device = find_device(name, true)?;
            let probe: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
            let mix = probe.GetMixFormat()?;
            let (rate, channels) = ((*mix).nSamplesPerSec, (*mix).nChannels.max(1));
            CoTaskMemFree(Some(mix as *const _));
            let (mut def, mut min) = (0i64, 0i64);
            probe.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
            // Exclusive mode needs a format the hardware takes as is.
            let candidates = [(Format::F32, 32, 32), (Format::I32, 32, 24), (Format::I32, 32, 32), (Format::I16, 16, 16)];
            let mut last_err = anyhow!("no format the mic accepts in exclusive mode");
            for (format, container, valid) in candidates {
                let wf = extensible(rate, channels, container, valid, format == Format::F32);
                let wfp = &wf as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX;
                if probe.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, wfp, None) != S_OK {
                    continue;
                }
                let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
                let client: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
                let client = match client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, min, min, wfp, None) {
                    Ok(()) => client,
                    Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                        // Use the aligned size the driver suggests, on a fresh client.
                        let frames = client.GetBufferSize()?;
                        let period = (10_000_000.0 * frames as f64 / rate as f64 + 0.5) as i64;
                        let again: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
                        if let Err(e) = again.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, period, period, wfp, None) {
                            last_err = e.into();
                            continue;
                        }
                        again
                    }
                    Err(e) => {
                        last_err = e.into();
                        continue;
                    }
                };
                let frames = client.GetBufferSize()?;
                if std::env::var_os("DITTO_DEBUG_AUDIO").is_some() {
                    eprintln!("[wasapi] {name}: exclusive {rate} Hz, {channels} ch, {format:?}, {frames} frames per period (min period {} µs)", min / 10);
                }
                let event = Event::new()?;
                client.SetEventHandle(event.0)?;
                return Ok(Self { client, event, format, channels: channels as usize, opened: Opened { name: name.to_string(), sample_rate: rate, period_frames: frames, exclusive: true } });
            }
            Err(last_err.context(format!("\"{name}\"")))
        }
    }

    fn run_capture(&self, stop: &AtomicBool, proc: &mut InputProcessor) -> Result<()> {
        // SAFETY: GetBuffer hands out `frames * channels` samples of
        // `self.format` that stay valid until ReleaseBuffer.
        unsafe {
            let cap: IAudioCaptureClient = self.client.GetService()?;
            self.client.Start()?;
            let ch = self.channels;
            while !stop.load(Ordering::Relaxed) {
                if WaitForSingleObject(self.event.0, 200) != WAIT_OBJECT_0 {
                    continue;
                }
                loop {
                    let packet = cap.GetNextPacketSize()?;
                    if packet == 0 {
                        break;
                    }
                    let mut data: *mut u8 = std::ptr::null_mut();
                    let (mut frames, mut flags) = (0u32, 0u32);
                    cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let n = frames as usize;
                    let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null();
                    // Channel 0 only, as in the standard backend.
                    let mut done = 0;
                    while done < n {
                        let block = (n - done).min(MAX_BLOCK);
                        proc.process(block, |buf| {
                            if silent {
                                buf.fill(0.0);
                                return;
                            }
                            for (i, s) in buf.iter_mut().enumerate() {
                                let at = (done + i) * ch;
                                *s = match self.format {
                                    Format::F32 => *(data as *const f32).add(at),
                                    Format::I16 => *(data as *const i16).add(at) as f32 / 32768.0,
                                    Format::I32 => *(data as *const i32).add(at) as f32 / 2_147_483_648.0,
                                };
                            }
                        });
                        done += block;
                    }
                    cap.ReleaseBuffer(frames)?;
                }
            }
            let _ = self.client.Stop();
        }
        Ok(())
    }

    fn run_render(&self, stop: &AtomicBool, feeder: &mut OutputFeeder) -> Result<()> {
        // SAFETY: GetBuffer hands out room for `avail * channels` samples of
        // `self.format`, valid until ReleaseBuffer.
        unsafe {
            let render: IAudioRenderClient = self.client.GetService()?;
            let size = self.client.GetBufferSize()?;
            // Start with the buffer full of silence so the first period can't underrun.
            let first = render.GetBuffer(size)?;
            std::ptr::write_bytes(first, 0, size as usize * self.channels * self.bytes_per_sample());
            render.ReleaseBuffer(size, 0)?;
            self.client.Start()?;
            let ch = self.channels;
            while !stop.load(Ordering::Relaxed) {
                if WaitForSingleObject(self.event.0, 200) != WAIT_OBJECT_0 {
                    continue;
                }
                let padding = self.client.GetCurrentPadding()?;
                let avail = size.saturating_sub(padding);
                if avail == 0 {
                    continue;
                }
                let data = render.GetBuffer(avail)?;
                let format = self.format;
                feeder.fill(avail as usize, |f, v| {
                    for c in 0..ch {
                        let at = f * ch + c;
                        match format {
                            Format::F32 => *(data as *mut f32).add(at) = v,
                            Format::I16 => *(data as *mut i16).add(at) = (v * 32767.0) as i16,
                            Format::I32 => *(data as *mut i32).add(at) = (v as f64 * 2_147_483_647.0) as i32,
                        }
                    }
                });
                render.ReleaseBuffer(avail, 0)?;
            }
            let _ = self.client.Stop();
        }
        Ok(())
    }

    fn bytes_per_sample(&self) -> usize {
        match self.format {
            Format::F32 | Format::I32 => 4,
            Format::I16 => 2,
        }
    }
}

// ---------------------------------------------------------------- helpers

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// A WAVE_FORMAT_EXTENSIBLE description of interleaved samples.
fn extensible(rate: u32, channels: u16, container: u16, valid: u16, float: bool) -> WAVEFORMATEXTENSIBLE {
    let block = channels * container / 8;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block as u32,
            nBlockAlign: block,
            wBitsPerSample: container,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: valid },
        dwChannelMask: if channels == 1 { 0x4 } else { 0x3 },
        SubFormat: if float { SUBTYPE_FLOAT } else { SUBTYPE_PCM },
    }
}

/// The sample layout of a device's mix format (almost always 32-bit float).
unsafe fn parse_format(f: &WAVEFORMATEX) -> Result<Format> {
    let tag = f.wFormatTag;
    let bits = f.wBitsPerSample;
    let (float, pcm) = if tag == WAVE_FORMAT_EXTENSIBLE {
        let ext = &*(f as *const WAVEFORMATEX as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        (sub == SUBTYPE_FLOAT, sub == SUBTYPE_PCM)
    } else {
        (tag == WAVE_FORMAT_IEEE_FLOAT, tag == WAVE_FORMAT_PCM)
    };
    match (float, pcm, bits) {
        (true, _, 32) => Ok(Format::F32),
        (_, true, 16) => Ok(Format::I16),
        (_, true, 32) => Ok(Format::I32),
        _ => bail!("unsupported mix format (tag {tag:#x}, {bits} bits)"),
    }
}

/// The active endpoint whose friendly name is exactly `name` (the same name
/// the standard backend shows).
unsafe fn find_device(name: &str, capture: bool) -> Result<IMMDevice> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let list = en.EnumAudioEndpoints(if capture { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)?;
    for i in 0..list.GetCount()? {
        let d = list.Item(i)?;
        let Ok(props) = d.OpenPropertyStore(STGM_READ) else { continue };
        let Ok(v) = props.GetValue(&PKEY_Device_FriendlyName) else { continue };
        if v.to_string() == name {
            return Ok(d);
        }
    }
    bail!("device \"{name}\" not found")
}

/// COM for this thread (multithreaded apartment), released on drop.
struct Com(bool);
impl Com {
    fn init() -> Self {
        // SAFETY: balanced with CoUninitialize in Drop when it succeeded.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

/// An auto-reset event handle, closed on drop.
struct Event(HANDLE);
impl Event {
    fn new() -> Result<Self> {
        // SAFETY: creates an unnamed auto-reset event owned by this value.
        Ok(Event(unsafe { CreateEventW(None, false, false, PCWSTR::null())? }))
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateEventW and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Raises the thread to the multimedia scheduler's "Pro Audio" class.
struct Mmcss(Option<HANDLE>);
impl Mmcss {
    fn enter() -> Self {
        let mut idx = 0u32;
        // SAFETY: registers the current thread; reverted in Drop.
        Mmcss(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut idx) }.ok())
    }
}
impl Drop for Mmcss {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            // SAFETY: `h` came from AvSetMmThreadCharacteristicsW on this thread.
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::Chain;
    use crate::graph::{BusControl, BusState};

    #[test]
    fn a_missing_device_hands_the_graph_back() {
        let voice = BusControl::new("voice", "Voice", &BusState { gain_db: 0.0, mute: false, to_mic: true, to_ear: false, to_voc: false });
        let (graph, _h) = Graph::new(Chain::empty(), voice, Vec::new());
        let r = start("No Such Microphone (Ditto test)", &[(SinkRole::Mic, "No Such Cable".into())], graph, Arc::new(EngineStats::default()), false);
        let Err((e, _graph)) = r else { panic!("opened a device that doesn't exist") };
        assert!(format!("{e:#}").contains("No Such Microphone"), "{e:#}");
    }
}
