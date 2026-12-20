//! Built-in modules. They use the same `Module` interface as extensions.

pub mod audio;
pub mod library;
pub mod media;
pub mod speech;
pub mod timewarp;
pub mod vocoder;

use ditto_engine::Node;
use ditto_host::Host;

/// Adds every built-in module to the host.
pub fn register_all(host: &mut Host) {
    let root = host.data.path("library");
    host.add_module(Box::new(library::Library::open(root)));
    host.add_module(Box::new(timewarp::TimeWarp::new()));
    host.add_module(Box::new(vocoder::Vocoder::open(host.data.path("songs"))));
    host.add_module(Box::new(media::Media::new()));
}

/// Two nodes sharing one bus (e.g. a player and a mic tap).
pub struct Both<A: Node, B: Node>(pub A, pub B);

impl<A: Node, B: Node> Node for Both<A, B> {
    fn pre_chain(&mut self, voice: &mut [f32]) {
        self.0.pre_chain(voice);
        self.1.pre_chain(voice);
    }
    fn observe(&mut self, raw: &[f32], voice: &[f32]) {
        self.0.observe(raw, voice);
        self.1.observe(raw, voice);
    }
    fn render(&mut self, out: &mut [f32]) -> bool {
        let a = self.0.render(out);
        let b = self.1.render(out);
        a || b
    }
    fn voice_open(&self) -> bool {
        self.0.voice_open() && self.1.voice_open()
    }
    fn voice_to_mic(&self) -> bool {
        self.0.voice_to_mic() && self.1.voice_to_mic()
    }
    fn prepare(&mut self, sample_rate: f32) {
        self.0.prepare(sample_rate);
        self.1.prepare(sample_rate);
    }
    fn wants_sidechain(&self) -> bool {
        self.0.wants_sidechain() || self.1.wants_sidechain()
    }
    fn sidechain(&mut self, send: &[f32]) {
        self.0.sidechain(send);
        self.1.sidechain(send);
    }
    fn takes_send(&self) -> bool {
        self.0.takes_send() || self.1.takes_send()
    }
}
