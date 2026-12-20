//! The mixer graph that runs inside the input callback.
//!
//! Microphone -> effect chain -> "voice" bus. Modules add more buses
//! (soundboard, song player, time-warp playback…), each a [`Node`] that can
//! also observe the raw and processed voice. Every bus has a gain, a mute
//! and three routes: MIC (what others hear), EAR (what you hear) and VOC
//! (a send that nodes such as the vocoder process along with the voice).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use crate::chain::Chain;

/// A source of audio and/or an observer of the voice, owned by the audio thread.
pub trait Node: Send {
    /// Adds audio into the voice path *before* the effect chain (e.g. a clip
    /// played "through effects"). `voice` holds the raw mic block.
    fn pre_chain(&mut self, _voice: &mut [f32]) {}
    /// Sees each block of raw mic input and the processed voice.
    fn observe(&mut self, _raw: &[f32], _voice: &[f32]) {}
    /// Writes this bus's audio into `out` (already zeroed). Return false if
    /// silent, which skips mixing.
    fn render(&mut self, _out: &mut [f32]) -> bool {
        false
    }
    /// Return false to silence the live voice (push-to-mute, time-warp hold).
    fn voice_open(&self) -> bool {
        true
    }
    /// Return false to keep the live voice off the mic (the virtual cable)
    /// while you still hear it yourself (hold-to-trigger).
    fn voice_to_mic(&self) -> bool {
        true
    }
    /// Called when the engine (re)starts at a sample rate. May allocate.
    fn prepare(&mut self, _sample_rate: f32) {}
    /// Return true to render after every other bus and get the VOC send
    /// through [`Node::sidechain`] first.
    fn wants_sidechain(&self) -> bool {
        false
    }
    /// The sum of this block's buses routed to VOC (after their gain and
    /// mute). Called right before `render`, only if `wants_sidechain`.
    fn sidechain(&mut self, _send: &[f32]) {}
    /// Return true while this node is using the VOC send: buses routed to
    /// VOC then reach the mic and ears only through it, not on their own.
    fn takes_send(&self) -> bool {
        false
    }
}

/// Thread-safe controls for one bus, shared with the UI.
#[derive(Debug)]
pub struct BusControl {
    pub id: String,
    pub name: String,
    gain: AtomicU32,
    mute: AtomicBool,
    to_mic: AtomicBool,
    to_ear: AtomicBool,
    to_voc: AtomicBool,
    peak: AtomicU32,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
pub struct BusState {
    pub gain_db: f32,
    pub mute: bool,
    pub to_mic: bool,
    pub to_ear: bool,
    /// Vocoded: goes through the vocoder (while it plays) instead of straight out.
    #[serde(default)]
    pub to_voc: bool,
}

impl BusControl {
    pub fn new(id: &str, name: &str, state: &BusState) -> Arc<Self> {
        let c = Arc::new(Self {
            id: id.into(),
            name: name.into(),
            gain: AtomicU32::new(0),
            mute: AtomicBool::new(false),
            to_mic: AtomicBool::new(true),
            to_ear: AtomicBool::new(false),
            to_voc: AtomicBool::new(false),
            peak: AtomicU32::new(0),
        });
        c.apply(state);
        c
    }
    pub fn apply(&self, s: &BusState) {
        self.gain.store(db_to_gain(s.gain_db).to_bits(), Ordering::Relaxed);
        self.mute.store(s.mute, Ordering::Relaxed);
        self.to_mic.store(s.to_mic, Ordering::Relaxed);
        self.to_ear.store(s.to_ear, Ordering::Relaxed);
        self.to_voc.store(s.to_voc, Ordering::Relaxed);
    }
    pub fn state(&self) -> BusState {
        BusState {
            gain_db: gain_to_db(self.gain()),
            mute: self.mute.load(Ordering::Relaxed),
            to_mic: self.to_mic.load(Ordering::Relaxed),
            to_ear: self.to_ear.load(Ordering::Relaxed),
            to_voc: self.to_voc.load(Ordering::Relaxed),
        }
    }
    #[inline]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    if db <= -60.0 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn gain_to_db(g: f32) -> f32 {
    if g <= 0.001 {
        -60.0
    } else {
        20.0 * g.log10()
    }
}

/// Ducking: lowers the voice on the mic while a clip, song or replay is
/// being sent there, so it comes through clearly.
#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct DuckSettings {
    pub enabled: bool,
    /// How far the voice goes down, in dB.
    pub depth_db: f32,
    /// How fast it goes down once something plays, and comes back after.
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Default for DuckSettings {
    fn default() -> Self {
        Self { enabled: false, depth_db: 10.0, attack_ms: 15.0, release_ms: 400.0 }
    }
}

impl DuckSettings {
    /// Keeps every value in a sensible range.
    pub fn clamped(self) -> Self {
        Self { enabled: self.enabled, depth_db: self.depth_db.clamp(0.0, 40.0), attack_ms: self.attack_ms.clamp(1.0, 500.0), release_ms: self.release_ms.clamp(20.0, 3000.0) }
    }
}

/// Ducking settings shared with the audio thread.
#[derive(Debug)]
pub struct DuckControl {
    enabled: AtomicBool,
    depth_db: AtomicU32,
    attack_ms: AtomicU32,
    release_ms: AtomicU32,
}

impl DuckControl {
    pub fn new(s: &DuckSettings) -> Arc<Self> {
        let c = Arc::new(Self { enabled: AtomicBool::new(false), depth_db: AtomicU32::new(0), attack_ms: AtomicU32::new(0), release_ms: AtomicU32::new(0) });
        c.set(s);
        c
    }

    pub fn set(&self, s: &DuckSettings) {
        let s = s.clamped();
        self.depth_db.store(s.depth_db.to_bits(), Ordering::Relaxed);
        self.attack_ms.store(s.attack_ms.to_bits(), Ordering::Relaxed);
        self.release_ms.store(s.release_ms.to_bits(), Ordering::Relaxed);
        self.enabled.store(s.enabled, Ordering::Relaxed);
    }

    fn get(&self, a: &AtomicU32) -> f32 {
        f32::from_bits(a.load(Ordering::Relaxed))
    }
}

/// A bus louder than this, going to the mic, ducks the voice (about -50 dBFS).
const DUCK_THRESHOLD: f32 = 0.003;

pub struct Bus {
    pub ctl: Arc<BusControl>,
    pub node: Box<dyn Node>,
}

pub enum GraphCmd {
    SetChain(Box<Chain>),
    AddBus(Bus),
    RemoveBus(Arc<BusControl>),
}

/// Things the audio thread hands back so they are freed elsewhere.
pub enum Trash {
    Chain(Box<Chain>),
    Bus(Bus),
}

pub const MAX_BLOCK: usize = 16_384;

pub struct Graph {
    chain: Box<Chain>,
    voice: Arc<BusControl>,
    buses: Vec<Bus>,
    scratch: Vec<f32>,
    raw: Vec<f32>,
    /// The VOC send for the current block.
    send: Vec<f32>,
    cmds: Consumer<GraphCmd>,
    trash: Producer<Trash>,
    sample_rate: f32,
    /// "Mute all": when set, nothing reaches the mic or your ears (meters still move).
    pub silence: Arc<AtomicBool>,
    pub duck: Arc<DuckControl>,
    /// Current voice gain from ducking (1 = not ducked), and whether a bus
    /// was sending to the mic in the last block.
    duck_gain: f32,
    duck_active: bool,
    duck_env: Vec<f32>,
}

/// The UI side of a running graph.
pub struct GraphHandle {
    cmds: Mutex<Producer<GraphCmd>>,
    trash: Mutex<Consumer<Trash>>,
}

impl GraphHandle {
    /// Queues a command. Fails only if the audio thread is far behind.
    pub fn send(&self, cmd: GraphCmd) -> Result<(), GraphCmd> {
        self.cmds.lock().unwrap().push(cmd).map_err(|rtrb::PushError::Full(c)| c)
    }

    /// Frees anything the audio thread handed back. Call now and then.
    pub fn collect_trash(&self) -> usize {
        let mut n = 0;
        let mut t = self.trash.lock().unwrap();
        while t.pop().is_ok() {
            n += 1;
        }
        n
    }
}

impl Graph {
    pub fn new(chain: Chain, voice: Arc<BusControl>, buses: Vec<Bus>) -> (Self, GraphHandle) {
        let (ctx, crx) = RingBuffer::new(256);
        let (ttx, trx) = RingBuffer::new(256);
        let g = Self {
            chain: Box::new(chain),
            voice,
            buses,
            scratch: vec![0.0; MAX_BLOCK],
            raw: vec![0.0; MAX_BLOCK],
            send: vec![0.0; MAX_BLOCK],
            cmds: crx,
            trash: ttx,
            sample_rate: 48_000.0,
            silence: Arc::new(AtomicBool::new(false)),
            duck: DuckControl::new(&DuckSettings::default()),
            duck_gain: 1.0,
            duck_active: false,
            duck_env: vec![1.0; MAX_BLOCK],
        };
        (g, GraphHandle { cmds: Mutex::new(ctx), trash: Mutex::new(trx) })
    }

    pub fn prepare(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.chain.prepare(sample_rate, MAX_BLOCK);
        for b in &mut self.buses {
            b.node.prepare(sample_rate);
        }
    }

    pub fn latency_samples(&self) -> usize {
        self.chain.latency_samples()
    }

    fn apply_commands(&mut self) {
        while let Ok(cmd) = self.cmds.pop() {
            match cmd {
                GraphCmd::SetChain(mut new) => {
                    // Chains arrive prepared (see `prepared_chain`), so swapping is just a move.
                    std::mem::swap(&mut self.chain, &mut new);
                    let _ = self.trash.push(Trash::Chain(new));
                }
                GraphCmd::AddBus(bus) => {
                    // Vec growth could allocate; buses are reserved generously at start.
                    if self.buses.len() < self.buses.capacity() {
                        self.buses.push(bus);
                    } else {
                        let _ = self.trash.push(Trash::Bus(bus));
                    }
                }
                GraphCmd::RemoveBus(ctl) => {
                    if let Some(i) = self.buses.iter().position(|b| Arc::ptr_eq(&b.ctl, &ctl)) {
                        let bus = self.buses.swap_remove(i);
                        let _ = self.trash.push(Trash::Bus(bus));
                    }
                    drop(ctl); // the UI still holds a reference, so this never frees
                }
            }
        }
    }

    /// Runs one block: `input` is raw mic audio and becomes the processed
    /// voice; `mic` and `ear` receive the two mixes. All slices same length.
    pub fn process(&mut self, input: &mut [f32], mic: &mut [f32], ear: &mut [f32]) {
        self.apply_commands();
        let n = input.len().min(MAX_BLOCK);
        let (input, mic, ear) = (&mut input[..n], &mut mic[..n], &mut ear[..n]);
        self.raw[..n].copy_from_slice(input);
        for b in &mut self.buses {
            b.node.pre_chain(input);
        }

        self.chain.process(input);

        let open = self.buses.iter().all(|b| b.node.voice_open());
        let to_mic = open && self.buses.iter().all(|b| b.node.voice_to_mic());
        for b in &mut self.buses {
            b.node.observe(&self.raw[..n], input);
        }

        mic.fill(0.0);
        ear.fill(0.0);
        // Ducking follows what went to the mic in the last block (one block
        // late, well inside any attack time).
        let ducking = self.fill_duck_env(n);
        // Meters show this block's loudest sample; mix_into only raises them.
        self.voice.peak.store(0, Ordering::Relaxed);
        mix_into(&self.voice, input, (to_mic, open), ducking.then_some(&self.duck_env[..n]), mic, ear);

        // Several nodes can share one channel (previews): meter the loudest.
        for b in &self.buses {
            b.ctl.peak.store(0, Ordering::Relaxed);
        }
        let mut to_mic_now = false;
        // Sources first (filling the VOC send), then nodes that use the send.
        let send = &mut self.send[..n];
        send.fill(0.0);
        let taken = self.buses.iter().any(|b| b.node.takes_send());
        for pass in [false, true] {
            for b in &mut self.buses {
                if b.node.wants_sidechain() != pass {
                    continue;
                }
                if pass {
                    b.node.sidechain(send);
                }
                let s = &mut self.scratch[..n];
                s.fill(0.0);
                if b.node.render(s) {
                    let voc = !pass && b.ctl.to_voc.load(Ordering::Relaxed);
                    if voc && !b.ctl.mute.load(Ordering::Relaxed) {
                        let g = b.ctl.gain();
                        for (d, v) in send.iter_mut().zip(s.iter()) {
                            *d += v * g;
                        }
                    }
                    // While the send is taken, a VOC bus is heard only through it.
                    let open = !(voc && taken);
                    let (peak, sent) = mix_into(&b.ctl, s, (open, open), None, mic, ear);
                    to_mic_now |= sent && peak > DUCK_THRESHOLD;
                }
            }
        }
        self.duck_active = to_mic_now;
        if self.silence.load(Ordering::Relaxed) {
            mic.fill(0.0);
            ear.fill(0.0);
        }
    }
}

/// Hands a chain to the audio thread already prepared at `sample_rate`.
pub fn prepared_chain(mut chain: Chain, sample_rate: f32) -> Box<Chain> {
    chain.prepare(sample_rate, MAX_BLOCK);
    Box::new(chain)
}

impl Graph {
    /// Fills `duck_env` with the voice's mic gain for the next `n` samples.
    /// Returns false when ducking is off and fully released (gain 1).
    fn fill_duck_env(&mut self, n: usize) -> bool {
        let d = &self.duck;
        let enabled = d.enabled.load(Ordering::Relaxed);
        if !enabled && self.duck_gain >= 1.0 {
            return false;
        }
        let target = if enabled && self.duck_active { db_to_gain(-d.get(&d.depth_db)) } else { 1.0 };
        let coef = |ms: f32| 1.0 - (-1.0 / (ms.max(0.1) * self.sample_rate / 1000.0)).exp();
        let k = if target < self.duck_gain { coef(d.get(&d.attack_ms)) } else { coef(d.get(&d.release_ms)) };
        let mut g = self.duck_gain;
        for e in &mut self.duck_env[..n] {
            g += (target - g) * k;
            *e = g;
        }
        // Snap to the end so release finishes instead of creeping forever.
        if (g - target).abs() < 1e-4 {
            g = target;
        }
        self.duck_gain = g;
        true
    }
}

/// `open` is (may reach the mic, may reach the ear) on top of the bus's own
/// routing; `duck` scales what goes to the mic, per sample. Returns the
/// block's peak and whether it was sent to the mic.
#[inline]
fn mix_into(ctl: &BusControl, src: &[f32], open: (bool, bool), duck: Option<&[f32]>, mic: &mut [f32], ear: &mut [f32]) -> (f32, bool) {
    let muted = ctl.mute.load(Ordering::Relaxed) || !(open.0 || open.1);
    let g = if muted { 0.0 } else { ctl.gain() };
    let mut peak = 0.0f32;
    let to_mic = ctl.to_mic.load(Ordering::Relaxed) && open.0;
    let to_ear = ctl.to_ear.load(Ordering::Relaxed) && open.1;
    for i in 0..src.len() {
        let v = src[i] * g;
        peak = peak.max(v.abs());
        if to_mic {
            mic[i] += duck.map_or(v, |d| v * d[i]);
        }
        if to_ear {
            ear[i] += v;
        }
    }
    if peak > f32::from_bits(ctl.peak.load(Ordering::Relaxed)) {
        ctl.peak.store(peak.to_bits(), Ordering::Relaxed);
    }
    (peak, to_mic && g > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Const(f32);
    impl Node for Const {
        fn render(&mut self, out: &mut [f32]) -> bool {
            out.fill(self.0);
            true
        }
    }

    struct Gate(Arc<AtomicBool>);
    impl Node for Gate {
        fn voice_open(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn st(gain_db: f32, to_mic: bool, to_ear: bool) -> BusState {
        BusState { gain_db, mute: false, to_mic, to_ear, to_voc: false }
    }

    #[test]
    fn routes_buses_to_mic_and_ear() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, false));
        let sb = BusControl::new("sb", "Soundboard", &st(0.0, true, true));
        let mut buses = Vec::with_capacity(8);
        buses.push(Bus { ctl: sb.clone(), node: Box::new(Const(0.25)) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice, buses);
        let mut input = [0.5f32; 8];
        let (mut mic, mut ear) = ([0.0f32; 8], [0.0f32; 8]);
        g.process(&mut input, &mut mic, &mut ear);
        assert!(mic.iter().all(|&v| (v - 0.75).abs() < 1e-6));
        assert!(ear.iter().all(|&v| (v - 0.25).abs() < 1e-6));
        assert!((sb.peak() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn voice_meter_follows_the_latest_block_and_mute_all_silences() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, true));
        let sb = BusControl::new("sb", "Soundboard", &st(0.0, true, true));
        let mut buses = Vec::with_capacity(8);
        buses.push(Bus { ctl: sb.clone(), node: Box::new(Const(0.25)) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice.clone(), buses);
        let (mut mic, mut ear) = ([0.0f32; 8], [0.0f32; 8]);
        g.process(&mut [0.9f32; 8], &mut mic, &mut ear);
        assert!((voice.peak() - 0.9).abs() < 1e-6);
        g.process(&mut [0.1f32; 8], &mut mic, &mut ear);
        assert!((voice.peak() - 0.1).abs() < 1e-6, "the meter drops when you get quieter");

        g.silence.store(true, Ordering::Relaxed);
        g.process(&mut [0.5f32; 8], &mut mic, &mut ear);
        assert!(mic.iter().chain(ear.iter()).all(|&v| v == 0.0), "mute all silences mic and ears");
        assert!(voice.peak() > 0.0, "meters still show you talking");
    }

    #[test]
    fn a_node_can_close_the_voice() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, true));
        let gate = Arc::new(AtomicBool::new(false));
        let mut buses = Vec::with_capacity(4);
        buses.push(Bus { ctl: BusControl::new("g", "G", &st(0.0, true, true)), node: Box::new(Gate(gate.clone())) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice, buses);
        let mut input = [0.5f32; 4];
        let (mut mic, mut ear) = ([1.0f32; 4], [1.0f32; 4]);
        g.process(&mut input, &mut mic, &mut ear);
        assert_eq!(mic, [0.0; 4]);
        gate.store(true, Ordering::Relaxed);
        let mut input = [0.5f32; 4];
        g.process(&mut input, &mut mic, &mut ear);
        assert_eq!(mic, [0.5; 4]);
    }

    struct MicGate(Arc<AtomicBool>);
    impl Node for MicGate {
        fn voice_to_mic(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
        fn render(&mut self, out: &mut [f32]) -> bool {
            out.fill(0.25);
            true
        }
    }

    #[test]
    fn a_node_can_keep_the_voice_off_the_mic_only() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, true));
        let gate = Arc::new(AtomicBool::new(false));
        let mut buses = Vec::with_capacity(4);
        buses.push(Bus { ctl: BusControl::new("clips", "Clips", &st(0.0, true, false)), node: Box::new(MicGate(gate.clone())) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice, buses);
        let (mut mic, mut ear) = ([0.0f32; 4], [0.0f32; 4]);
        g.process(&mut [0.5f32; 4], &mut mic, &mut ear);
        assert_eq!(mic, [0.25; 4], "clips still reach the mic, the voice doesn't");
        assert_eq!(ear, [0.5; 4], "you still hear yourself");
        gate.store(true, Ordering::Relaxed);
        g.process(&mut [0.5f32; 4], &mut mic, &mut ear);
        assert_eq!(mic, [0.75; 4]);
    }

    #[test]
    fn ducking_lowers_the_voice_on_the_mic_while_a_clip_plays() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, true));
        let clip = Arc::new(AtomicBool::new(false));
        struct Clip(Arc<AtomicBool>);
        impl Node for Clip {
            fn render(&mut self, out: &mut [f32]) -> bool {
                let on = self.0.load(Ordering::Relaxed);
                out.fill(if on { 0.1 } else { 0.0 });
                on
            }
        }
        let mut buses = Vec::with_capacity(4);
        buses.push(Bus { ctl: BusControl::new("clips", "Clips", &st(0.0, true, false)), node: Box::new(Clip(clip.clone())) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice, buses);
        g.prepare(48_000.0);
        let run = |g: &mut Graph, blocks: usize| {
            let (mut mic, mut ear) = ([0.0f32; 480], [0.0f32; 480]);
            for _ in 0..blocks {
                g.process(&mut [0.5f32; 480], &mut mic, &mut ear);
            }
            (mic[479], ear[479])
        };
        // Off by default: a clip doesn't change the voice.
        clip.store(true, Ordering::Relaxed);
        assert!((run(&mut g, 20).0 - 0.6).abs() < 1e-4);

        g.duck.set(&DuckSettings { enabled: true, depth_db: 20.0, attack_ms: 10.0, release_ms: 100.0 });
        let (mic, ear) = run(&mut g, 20); // 200 ms: fully ducked
        assert!((mic - (0.05 + 0.1)).abs() < 2e-3, "voice at -20 dB plus the clip: {mic}");
        assert!((ear - 0.5).abs() < 1e-6, "your own monitor isn't ducked");

        clip.store(false, Ordering::Relaxed);
        let (mic, _) = run(&mut g, 2); // 20 ms into a 100 ms release
        assert!(mic > 0.05 && mic < 0.4, "{mic}");
        let (mic, _) = run(&mut g, 100);
        assert!((mic - 0.5).abs() < 1e-3, "back to full: {mic}");
    }

    #[test]
    fn commands_swap_chain_and_add_remove_buses() {
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, false));
        let (mut g, h) = Graph::new(Chain::empty(), voice, Vec::with_capacity(4));
        let ctl = BusControl::new("c", "C", &st(-6.0206, true, false));
        h.send(GraphCmd::AddBus(Bus { ctl: ctl.clone(), node: Box::new(Const(1.0)) })).ok().unwrap();
        h.send(GraphCmd::SetChain(prepared_chain(Chain::empty(), 48_000.0))).ok().unwrap();
        let mut input = [0.0f32; 4];
        let (mut mic, mut ear) = ([0.0f32; 4], [0.0f32; 4]);
        g.process(&mut input, &mut mic, &mut ear);
        assert!((mic[0] - 0.5).abs() < 1e-3);
        assert_eq!(h.collect_trash(), 1); // the old chain

        h.send(GraphCmd::RemoveBus(ctl)).ok().unwrap();
        g.process(&mut input, &mut mic, &mut ear);
        assert_eq!(mic, [0.0; 4]);
        assert!(h.collect_trash() >= 1);
    }

    #[test]
    fn voc_send_reaches_sidechain_nodes_whatever_the_bus_order() {
        struct Sink(Arc<AtomicU32>, Arc<AtomicBool>);
        impl Node for Sink {
            fn wants_sidechain(&self) -> bool {
                true
            }
            fn takes_send(&self) -> bool {
                self.1.load(Ordering::Relaxed)
            }
            fn sidechain(&mut self, send: &[f32]) {
                self.0.store(send[0].to_bits(), Ordering::Relaxed);
            }
        }
        let voice = BusControl::new("voice", "Voice", &st(0.0, true, false));
        let got = Arc::new(AtomicU32::new(0));
        let taking = Arc::new(AtomicBool::new(false));
        let media = BusControl::new("media", "Media", &BusState { to_voc: true, ..st(-6.0206, true, false) });
        let mut buses = Vec::with_capacity(4);
        // The sink comes first in the list but still sees this block's send.
        buses.push(Bus { ctl: BusControl::new("voc", "Vocoder", &st(0.0, true, true)), node: Box::new(Sink(got.clone(), taking.clone())) });
        buses.push(Bus { ctl: media.clone(), node: Box::new(Const(0.5)) });
        buses.push(Bus { ctl: BusControl::new("clips", "Clips", &st(0.0, true, true)), node: Box::new(Const(0.1)) });
        let (mut g, _h) = Graph::new(Chain::empty(), voice, buses);
        let (mut mic, mut ear) = ([0.0f32; 4], [0.0f32; 4]);
        g.process(&mut [0.0f32; 4], &mut mic, &mut ear);
        assert!((f32::from_bits(got.load(Ordering::Relaxed)) - 0.25).abs() < 1e-3, "only VOC buses, after their gain");
        assert!((mic[0] - 0.35).abs() < 1e-6, "not taken: media still plays on its own");

        taking.store(true, Ordering::Relaxed);
        g.process(&mut [0.0f32; 4], &mut mic, &mut ear);
        assert!((f32::from_bits(got.load(Ordering::Relaxed)) - 0.25).abs() < 1e-3);
        assert!((mic[0] - 0.1).abs() < 1e-6, "taken: media is heard only through the vocoder");

        media.apply(&BusState { mute: true, to_voc: true, ..st(0.0, false, false) });
        g.process(&mut [0.0f32; 4], &mut mic, &mut ear);
        assert_eq!(f32::from_bits(got.load(Ordering::Relaxed)), 0.0, "a muted bus feeds nothing");
    }

    #[test]
    fn db_conversions_round_trip() {
        for db in [-24.0f32, -6.0, 0.0, 6.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-3);
        }
        assert_eq!(db_to_gain(-60.0), 0.0);
    }
}
