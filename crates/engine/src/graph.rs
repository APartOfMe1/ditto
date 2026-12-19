//! The mixer graph that runs inside the input callback.
//!
//! Microphone -> effect chain -> "voice" bus. Modules add more buses
//! (soundboard, song player, time-warp playback…), each a [`Node`] that can
//! also observe the raw and processed voice. Every bus has a gain, a mute
//! and two routes: MIC (what others hear) and EAR (what you hear).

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
    /// Called when the engine (re)starts at a sample rate. May allocate.
    fn prepare(&mut self, _sample_rate: f32) {}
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
    peak: AtomicU32,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
pub struct BusState {
    pub gain_db: f32,
    pub mute: bool,
    pub to_mic: bool,
    pub to_ear: bool,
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
    }
    pub fn state(&self) -> BusState {
        BusState {
            gain_db: gain_to_db(self.gain()),
            mute: self.mute.load(Ordering::Relaxed),
            to_mic: self.to_mic.load(Ordering::Relaxed),
            to_ear: self.to_ear.load(Ordering::Relaxed),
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
    cmds: Consumer<GraphCmd>,
    trash: Producer<Trash>,
    sample_rate: f32,
    /// "Mute all": when set, nothing reaches the mic or your ears (meters still move).
    pub silence: Arc<AtomicBool>,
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
            cmds: crx,
            trash: ttx,
            sample_rate: 48_000.0,
            silence: Arc::new(AtomicBool::new(false)),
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
        for b in &mut self.buses {
            b.node.observe(&self.raw[..n], input);
        }

        mic.fill(0.0);
        ear.fill(0.0);
        // Meters show this block's loudest sample; mix_into only raises them.
        self.voice.peak.store(0, Ordering::Relaxed);
        mix_into(&self.voice, input, open, mic, ear);

        // Several nodes can share one channel (previews): meter the loudest.
        for b in &self.buses {
            b.ctl.peak.store(0, Ordering::Relaxed);
        }
        for b in &mut self.buses {
            let s = &mut self.scratch[..n];
            s.fill(0.0);
            if b.node.render(s) {
                mix_into(&b.ctl, s, true, mic, ear);
            }
        }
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

#[inline]
fn mix_into(ctl: &BusControl, src: &[f32], open: bool, mic: &mut [f32], ear: &mut [f32]) {
    let muted = ctl.mute.load(Ordering::Relaxed) || !open;
    let g = if muted { 0.0 } else { ctl.gain() };
    let mut peak = 0.0f32;
    let to_mic = ctl.to_mic.load(Ordering::Relaxed);
    let to_ear = ctl.to_ear.load(Ordering::Relaxed);
    for i in 0..src.len() {
        let v = src[i] * g;
        peak = peak.max(v.abs());
        if to_mic {
            mic[i] += v;
        }
        if to_ear {
            ear[i] += v;
        }
    }
    if peak > f32::from_bits(ctl.peak.load(Ordering::Relaxed)) {
        ctl.peak.store(peak.to_bits(), Ordering::Relaxed);
    }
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
        BusState { gain_db, mute: false, to_mic, to_ear }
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
    fn db_conversions_round_trip() {
        for db in [-24.0f32, -6.0, 0.0, 6.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-3);
        }
        assert_eq!(db_to_gain(-60.0), 0.0);
    }
}
