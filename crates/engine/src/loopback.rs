//! Capturing what other programs play (Windows process loopback), and
//! listing the programs that are making sound.
//!
//! Capture includes the target's child processes, so pointing it at a
//! browser's main process catches every tab (and its audio service).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::Result;
use rtrb::Producer;
use serde::Serialize;

/// A program with an audio session on any output device.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AudioProgram {
    /// The root process of this program (what capture targets).
    pub pid: u32,
    /// Executable name, e.g. `chrome.exe`. Programs are remembered by this.
    pub exe: String,
    /// Friendly name from the exe's version info, else the exe name.
    pub name: String,
    /// Full path of the exe, when Windows lets us read it.
    pub path: Option<String>,
    /// Playing right now (an active session).
    pub active: bool,
    /// Current output level, 0..1.
    pub peak: f32,
}

/// Live numbers from a running capture, shared with the host thread.
#[derive(Debug, Default)]
pub struct CaptureStatus {
    pub frames: AtomicU64,
    peak: AtomicU32,
    pub error: Mutex<Option<String>>,
    pub dropped: AtomicU64,
}

impl CaptureStatus {
    /// The peak since the last call, 0..1.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }
    fn note_peak(&self, p: f32) {
        let old = f32::from_bits(self.peak.load(Ordering::Relaxed));
        if p > old {
            self.peak.store(p.to_bits(), Ordering::Relaxed);
        }
    }
}

/// A running capture of one program. Stopping hands the ring's writer back.
pub struct Capture {
    pub pid: u32,
    pub status: Arc<CaptureStatus>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Producer<f32>>>,
}

impl Capture {
    /// Starts capturing `pid` and its children as mono at `rate` into `tx`.
    /// On failure the writer comes back with the error.
    pub fn start(pid: u32, rate: u32, tx: Producer<f32>) -> std::result::Result<Capture, (anyhow::Error, Producer<f32>)> {
        imp::start(pid, rate, tx)
    }

    /// Stops and returns the writer so the next capture can reuse the ring.
    pub fn stop(mut self) -> Option<Producer<f32>> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().and_then(|t| t.join().ok())
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Programs making (or able to make) sound, one per exe, excluding Ditto
/// and anything it started.
pub fn audio_programs() -> Result<Vec<AudioProgram>> {
    imp::audio_programs()
}

/// The root process of a running exe (the one whose parent isn't the same exe).
pub fn root_pid_of(exe: &str) -> Option<u32> {
    imp::root_pid_of(exe)
}

/// Mono mix of interleaved frames.
#[cfg_attr(not(windows), allow(dead_code))]
fn downmix(frames: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels == 1 {
        out.extend_from_slice(frames);
        return;
    }
    let k = 1.0 / channels as f32;
    out.extend(frames.chunks_exact(channels).map(|f| f.iter().sum::<f32>() * k));
}

#[cfg(windows)]
mod imp {
    use super::*;
    use anyhow::{anyhow, bail, Context};
    use std::collections::HashMap;
    use std::time::Duration;
    use windows::core::{implement, Interface, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{CreateEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

    /// COM for this thread. Only undoes its own init: on a thread that already
    /// has COM in another mode (the UI thread, which WebView2 needs), init fails
    /// and an unmatched CoUninitialize would tear COM down under the webviews.
    struct Com(bool);
    impl Com {
        fn init() -> Self {
            Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }
    }
    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() }
            }
        }
    }

    struct Proc {
        pid: u32,
        ppid: u32,
        exe: String,
    }

    fn processes() -> Vec<Proc> {
        let mut out = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            if Process32FirstW(snap, &mut e).is_ok() {
                loop {
                    let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                    out.push(Proc { pid: e.th32ProcessID, ppid: e.th32ParentProcessID, exe: String::from_utf16_lossy(&e.szExeFile[..n]) });
                    if Process32NextW(snap, &mut e).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    fn root_of(procs: &[Proc], exe: &str) -> Option<u32> {
        let same: Vec<&Proc> = procs.iter().filter(|p| p.exe.eq_ignore_ascii_case(exe)).collect();
        let pids: Vec<u32> = same.iter().map(|p| p.pid).collect();
        same.iter().find(|p| !pids.contains(&p.ppid)).or(same.first()).map(|p| p.pid)
    }

    pub fn root_pid_of(exe: &str) -> Option<u32> {
        root_of(&processes(), exe)
    }

    /// True if `pid` is `root` or one of its descendants.
    fn under(parents: &HashMap<u32, u32>, mut pid: u32, root: u32) -> bool {
        for _ in 0..64 {
            if pid == root {
                return true;
            }
            match parents.get(&pid) {
                Some(&p) if p != pid && p != 0 => pid = p,
                _ => return false,
            }
        }
        false
    }

    fn exe_path(pid: u32) -> Option<String> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
            let _ = CloseHandle(h);
            ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    /// The FileDescription from an exe's version info ("Google Chrome").
    fn file_description(path: &str) -> Option<String> {
        unsafe {
            let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let p = PCWSTR(wide.as_ptr());
            let size = GetFileVersionInfoSizeW(p, None);
            if size == 0 {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            GetFileVersionInfoW(p, 0, size, data.as_mut_ptr().cast()).ok()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            let q: Vec<u16> = "\\VarFileInfo\\Translation".encode_utf16().chain([0]).collect();
            let mut langs = vec![(0x0409u16, 0x04b0u16)];
            if VerQueryValueW(data.as_ptr().cast(), PCWSTR(q.as_ptr()), &mut ptr, &mut len).as_bool() && len >= 4 {
                let t = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
                langs.insert(0, (t[0], t[1]));
            }
            for (lang, cp) in langs {
                let q: Vec<u16> = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription").encode_utf16().chain([0]).collect();
                if VerQueryValueW(data.as_ptr().cast(), PCWSTR(q.as_ptr()), &mut ptr, &mut len).as_bool() && len > 1 {
                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize - 1));
                    let s = s.trim().to_string();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
            None
        }
    }

    /// Runs on a thread of its own so COM is always ours to set up, whatever
    /// thread asks (UI calls arrive on the webview thread).
    pub fn audio_programs() -> Result<Vec<AudioProgram>> {
        std::thread::spawn(programs_here).join().map_err(|_| anyhow!("listing programs panicked"))?
    }

    fn programs_here() -> Result<Vec<AudioProgram>> {
        let _com = Com::init();
        let procs = processes();
        let parents: HashMap<u32, u32> = procs.iter().map(|p| (p.pid, p.ppid)).collect();
        let names: HashMap<u32, &str> = procs.iter().map(|p| (p.pid, p.exe.as_str())).collect();
        let me = std::process::id();
        let mut by_exe: HashMap<String, AudioProgram> = HashMap::new();
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devs = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for i in 0..devs.GetCount()? {
                let Ok(dev) = devs.Item(i) else { continue };
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(list) = mgr.GetSessionEnumerator() else { continue };
                for j in 0..list.GetCount().unwrap_or(0) {
                    let Ok(ctl) = list.GetSession(j) else { continue };
                    let Ok(s2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                    let pid = s2.GetProcessId().unwrap_or(0);
                    if pid == 0 || under(&parents, pid, me) {
                        continue;
                    }
                    let Some(exe) = names.get(&pid).map(|s| s.to_string()) else { continue };
                    let state = s2.GetState().unwrap_or(AudioSessionStateExpired);
                    if state == AudioSessionStateExpired {
                        continue;
                    }
                    let peak = ctl.cast::<IAudioMeterInformation>().ok().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0);
                    let key = exe.to_lowercase();
                    let e = by_exe.entry(key).or_insert_with(|| {
                        let root = root_of(&procs, &exe).unwrap_or(pid);
                        let path = exe_path(root).or_else(|| exe_path(pid));
                        let name = path.as_deref().and_then(file_description).unwrap_or_else(|| exe.trim_end_matches(".exe").to_string());
                        AudioProgram { pid: root, exe: exe.clone(), name, path, active: false, peak: 0.0 }
                    });
                    e.active |= state == AudioSessionStateActive;
                    e.peak = e.peak.max(peak);
                }
            }
        }
        let mut out: Vec<AudioProgram> = by_exe.into_values().collect();
        out.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(out)
    }

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct Done(HANDLE);
    impl IAgileObject_Impl for Done {}
    impl IActivateAudioInterfaceCompletionHandler_Impl for Done {
        fn ActivateCompleted(&self, _op: Option<&IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
            unsafe { SetEvent(self.0) }
        }
    }

    /// A PROPVARIANT holding a VT_BLOB, laid out as on 64-bit Windows.
    #[repr(C)]
    struct BlobProp {
        vt: u16,
        r1: u16,
        r2: u16,
        r3: u16,
        cb: u32,
        data: *const u8,
    }

    struct Handles(Vec<HANDLE>);
    impl Drop for Handles {
        fn drop(&mut self) {
            for h in &self.0 {
                unsafe {
                    let _ = CloseHandle(*h);
                }
            }
        }
    }

    const CHANNELS: usize = 2;

    unsafe fn open(pid: u32, rate: u32, handles: &mut Handles) -> Result<(IAudioClient, IAudioCaptureClient, HANDLE)> {
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
            },
        };
        let prop = BlobProp { vt: 65, r1: 0, r2: 0, r3: 0, cb: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, data: &params as *const _ as *const u8 };
        let done = CreateEventW(None, false, false, PCWSTR::null())?;
        handles.0.push(done);
        let handler: IActivateAudioInterfaceCompletionHandler = Done(done).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&prop as *const BlobProp as *const windows::core::PROPVARIANT), &handler)?;
        if WaitForSingleObject(done, 5000) != WAIT_OBJECT_0 {
            bail!("capture didn't start in time");
        }
        let mut hr = HRESULT(0);
        let mut unk = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok().context("process loopback")?;
        let client: IAudioClient = unk.ok_or_else(|| anyhow!("no audio client"))?.cast()?;
        // 32-bit float at the engine's rate; Windows converts for us.
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: CHANNELS as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 4 * CHANNELS as u32,
            nBlockAlign: 4 * CHANNELS as u16,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            200_000,
            0,
            &fmt,
            None,
        )?;
        let ev = CreateEventW(None, false, false, PCWSTR::null())?;
        handles.0.push(ev);
        client.SetEventHandle(ev)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        Ok((client, cap, ev))
    }

    pub fn start(pid: u32, rate: u32, tx: Producer<f32>) -> std::result::Result<Capture, (anyhow::Error, Producer<f32>)> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(CaptureStatus::default());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::result::Result<(), (String, Producer<f32>)>>();
        let (stop2, status2) = (stop.clone(), status.clone());
        let thread = std::thread::Builder::new()
            .name("ditto-app-capture".into())
            .spawn(move || {
                let mut tx = tx;
                let _com = Com::init();
                let mut handles = Handles(Vec::new());
                let (client, cap, ev) = match unsafe { open(pid, rate, &mut handles) } {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = ready_tx.send(Err((format!("{e:#}"), tx)));
                        // The writer went back with the error; hand back a dummy.
                        return rtrb::RingBuffer::new(1).0;
                    }
                };
                if let Err(e) = unsafe { client.Start() } {
                    let _ = ready_tx.send(Err((e.to_string(), tx)));
                    return rtrb::RingBuffer::new(1).0;
                }
                let _ = ready_tx.send(Ok(()));
                let mut mono = Vec::with_capacity(4096);
                while !stop2.load(Ordering::Relaxed) {
                    unsafe {
                        let _ = WaitForSingleObject(ev, 50);
                    }
                    loop {
                        let n = match unsafe { cap.GetNextPacketSize() } {
                            Ok(n) => n,
                            Err(e) => {
                                *status2.error.lock().unwrap() = Some(e.to_string());
                                break;
                            }
                        };
                        if n == 0 {
                            break;
                        }
                        let mut data = std::ptr::null_mut();
                        let mut frames = 0u32;
                        let mut flags = 0u32;
                        if unsafe { cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.is_err() {
                            break;
                        }
                        let count = frames as usize;
                        if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                            mono.clear();
                            mono.resize(count, 0.0);
                        } else {
                            let s = unsafe { std::slice::from_raw_parts(data as *const f32, count * CHANNELS) };
                            downmix(s, CHANNELS, &mut mono);
                        }
                        unsafe {
                            let _ = cap.ReleaseBuffer(frames);
                        }
                        status2.note_peak(mono.iter().fold(0.0f32, |m, x| m.max(x.abs())));
                        status2.frames.fetch_add(count as u64, Ordering::Relaxed);
                        let room = tx.slots().min(mono.len());
                        if room < mono.len() {
                            status2.dropped.fetch_add((mono.len() - room) as u64, Ordering::Relaxed);
                        }
                        if let Ok(mut chunk) = tx.write_chunk_uninit(room) {
                            let (a, b) = chunk.as_mut_slices();
                            let split = a.len();
                            for (d, s) in a.iter_mut().zip(&mono[..split]) {
                                d.write(*s);
                            }
                            for (d, s) in b.iter_mut().zip(&mono[split..room]) {
                                d.write(*s);
                            }
                            unsafe { chunk.commit_all() };
                        }
                    }
                }
                unsafe {
                    let _ = client.Stop();
                }
                tx
            });
        let thread = match thread {
            Ok(t) => t,
            Err(e) => return Err((anyhow!("couldn't start the capture thread: {e}"), rtrb::RingBuffer::new(1).0)),
        };
        match ready_rx.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok(())) => Ok(Capture { pid, status, stop, thread: Some(thread) }),
            Ok(Err((msg, tx))) => {
                let _ = thread.join();
                Err((anyhow!(msg), tx))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                let tx = thread.join().unwrap_or_else(|_| rtrb::RingBuffer::new(1).0);
                Err((anyhow!("capture didn't start in time"), tx))
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn start(_pid: u32, _rate: u32, tx: Producer<f32>) -> std::result::Result<Capture, (anyhow::Error, Producer<f32>)> {
        Err((anyhow::anyhow!("capturing other programs needs Windows"), tx))
    }
    pub fn audio_programs() -> Result<Vec<AudioProgram>> {
        Ok(Vec::new())
    }
    pub fn root_pid_of(_exe: &str) -> Option<u32> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn downmix_averages_channels() {
        let mut out = Vec::new();
        super::downmix(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2, &mut out);
        assert_eq!(out, vec![0.5, 0.5, 0.0]);
    }
}
