//! How much CPU Ditto's own process uses, for Settings › About.

use std::time::{Duration, Instant};

/// Samples the process's CPU time and turns the change into a percentage of
/// the whole machine (100% = every core busy), like Task Manager shows.
pub struct CpuMeter {
    last: Option<(Instant, Duration)>,
    percent: Option<f32>,
}

impl Default for CpuMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuMeter {
    pub fn new() -> Self {
        Self { last: None, percent: None }
    }

    /// The last reading; None until two samples have been taken.
    pub fn percent(&self) -> Option<f32> {
        self.percent
    }

    /// Takes a sample now.
    pub fn sample(&mut self) {
        let Some(cpu) = process_cpu_time() else { return };
        let now = Instant::now();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        if let Some(p) = self.update(now, cpu, cores) {
            self.percent = Some(p);
        }
    }

    fn update(&mut self, now: Instant, cpu: Duration, cores: usize) -> Option<f32> {
        let prev = self.last.replace((now, cpu));
        let (t0, c0) = prev?;
        let wall = now.saturating_duration_since(t0).as_secs_f32();
        if wall <= 0.0 {
            return None;
        }
        let used = cpu.saturating_sub(c0).as_secs_f32();
        Some((used / (wall * cores.max(1) as f32) * 100.0).clamp(0.0, 100.0))
    }
}

/// Kernel plus user time the process has used so far.
#[cfg(windows)]
fn process_cpu_time() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut create, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the pseudo-handle from GetCurrentProcess is always valid and the
    // four FILETIMEs are plain out-parameters owned by this frame.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut create, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Some(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
}

#[cfg(not(windows))]
fn process_cpu_time() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_of_the_whole_machine() {
        let mut m = CpuMeter::new();
        let t = Instant::now();
        assert_eq!(m.update(t, Duration::from_millis(100), 4), None, "needs two samples");
        // 200 ms of CPU over 1 s on 4 cores = 5%.
        let p = m.update(t + Duration::from_secs(1), Duration::from_millis(300), 4).unwrap();
        assert!((p - 5.0).abs() < 0.01, "{p}");
    }

    #[test]
    fn reads_this_process() {
        let mut m = CpuMeter::new();
        m.sample();
        let start = Instant::now();
        let mut x = 0u64;
        while start.elapsed() < Duration::from_millis(60) {
            x = x.wrapping_mul(31).wrapping_add(7); // burn a little CPU
        }
        std::hint::black_box(x);
        m.sample();
        if cfg!(windows) {
            assert!(m.percent().is_some_and(|p| p > 0.0));
        }
    }
}
